//! Decoder-only transformers of the Llama family, as GGUF files describe
//! them: token embeddings, then for each layer RMS norm, attention with
//! rotary positions (grouped-query: fewer key/value heads than query
//! heads), RMS norm and a SwiGLU feed-forward block, then a final norm and
//! the output projection.
//!
//! Architectures: `llama` (Llama 2 and 3, TinyLlama, SmolLM, Mistral: rotary
//! pairs are adjacent values) and `qwen2` (Qwen 2 and 2.5: biases on the
//! query, key and value projections, rotary pairs half a head apart).

use crate::gguf::{Error as GgufError, Gguf, TensorInfo};
use crate::math::{exp, pow64, sin_cos64, sqrt};
use crate::quant::{self, QVec, Type};
use crate::simd;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;

/// Why a model could not be loaded.
#[derive(Debug, Clone, PartialEq)]
pub enum Error {
    File(GgufError),
    /// An architecture this engine does not run (its name).
    Architecture(String),
    /// A metadata key that is missing or has the wrong type.
    Missing(&'static str),
    /// A tensor that is missing (its name).
    Tensor(String),
    /// A tensor whose shape or type does not fit the model (its name).
    Shape(String),
    /// Not enough memory.
    Memory,
}

impl From<GgufError> for Error {
    fn from(e: GgufError) -> Error {
        Error::File(e)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    Llama,
    Qwen2,
}

/// The shape of a model.
#[derive(Debug, Clone)]
pub struct Config {
    pub arch: Arch,
    pub dim: usize,
    pub layers: usize,
    pub heads: usize,
    pub kv_heads: usize,
    pub head_dim: usize,
    pub ffn: usize,
    pub vocab: usize,
    /// The context length the model was trained with.
    pub train_ctx: usize,
    pub eps: f32,
    pub rope_base: f32,
    /// How many values of each head are rotated (usually all of them).
    pub rope_dim: usize,
    /// Rotary pairs half a head apart (NeoX style) rather than adjacent.
    pub rope_neox: bool,
}

impl Config {
    pub fn kv_dim(&self) -> usize {
        self.kv_heads * self.head_dim
    }

    pub fn q_dim(&self) -> usize {
        self.heads * self.head_dim
    }
}

/// A weight matrix: `rows` rows of `cols` values.
pub struct Matrix<'a> {
    pub ty: Type,
    pub rows: usize,
    pub cols: usize,
    data: Data<'a>,
}

enum Data<'a> {
    /// Quantized blocks, straight from the file.
    Blocks(&'a [u8]),
    /// Float values (f32, f16 and bf16 tensors are converted at load time).
    Floats(Vec<f32>),
}

impl<'a> Matrix<'a> {
    fn load(
        file: &Gguf<'a>,
        t: &TensorInfo<'a>,
        cols: usize,
        rows: usize,
    ) -> Result<Matrix<'a>, Error> {
        let n = cols.checked_mul(rows).ok_or_else(|| Error::Shape(t.name.into()))?;
        if t.dims[0] as usize != cols || t.elements() != n as u64 {
            return Err(Error::Shape(t.name.into()));
        }
        let ty = Type::from_id(t.ty).ok_or(Error::File(GgufError::TensorType(t.ty)))?;
        let bytes = file.tensor_bytes(t)?;
        let data = match ty {
            Type::F32 | Type::F16 | Type::BF16 => {
                let mut v = Vec::new();
                v.try_reserve_exact(n).map_err(|_| Error::Memory)?;
                v.resize(n, 0.0);
                quant::dequantize(ty, bytes, &mut v);
                Data::Floats(v)
            }
            _ => {
                if !cols.is_multiple_of(32) {
                    return Err(Error::Shape(t.name.into()));
                }
                Data::Blocks(bytes)
            }
        };
        Ok(Matrix { ty, rows, cols, data })
    }

    /// `out = M x`; `xq` is `x` quantized (used by quantized matrices).
    pub fn matvec(&self, x: &[f32], xq: &QVec, out: &mut [f32]) {
        debug_assert_eq!(x.len(), self.cols);
        match &self.data {
            Data::Floats(v) => {
                for (r, o) in out.iter_mut().enumerate().take(self.rows) {
                    *o = simd::dot(&v[r * self.cols..(r + 1) * self.cols], x);
                }
            }
            Data::Blocks(b) => {
                let rb = self.ty.row_bytes(self.cols);
                for (r, o) in out.iter_mut().enumerate().take(self.rows) {
                    *o = quant::dot_row(self.ty, &b[r * rb..(r + 1) * rb], xq);
                }
            }
        }
    }

    /// Row `r` as f32 values.
    pub fn row(&self, r: usize, out: &mut [f32]) {
        match &self.data {
            Data::Floats(v) => out.copy_from_slice(&v[r * self.cols..(r + 1) * self.cols]),
            Data::Blocks(b) => {
                let rb = self.ty.row_bytes(self.cols);
                quant::dequantize(self.ty, &b[r * rb..(r + 1) * rb], out);
            }
        }
    }

    /// Whether `x` must be quantized before `matvec`.
    fn quantized(&self) -> bool {
        matches!(self.data, Data::Blocks(_))
    }
}

struct Layer<'a> {
    attn_norm: Vec<f32>,
    wq: Matrix<'a>,
    wk: Matrix<'a>,
    wv: Matrix<'a>,
    bq: Option<Vec<f32>>,
    bk: Option<Vec<f32>>,
    bv: Option<Vec<f32>>,
    wo: Matrix<'a>,
    ffn_norm: Vec<f32>,
    gate: Matrix<'a>,
    up: Matrix<'a>,
    down: Matrix<'a>,
}

/// A loaded model: its shape and weights (borrowed from the file's bytes).
pub struct Model<'a> {
    pub config: Config,
    embed: Matrix<'a>,
    layers: Vec<Layer<'a>>,
    out_norm: Vec<f32>,
    /// `None` when the output projection is the embedding matrix.
    output: Option<Matrix<'a>>,
    inv_freq: Vec<f64>,
}

fn meta_u(file: &Gguf, arch: &str, key: &'static str) -> Result<usize, Error> {
    let mut k = String::from(arch);
    k.push('.');
    k.push_str(key);
    file.get_u64(&k).map(|v| v as usize).ok_or(Error::Missing(key))
}

fn floats(file: &Gguf, name: &str, n: usize) -> Result<Vec<f32>, Error> {
    let t = file.tensor(name).ok_or_else(|| Error::Tensor(name.into()))?;
    if t.elements() != n as u64 {
        return Err(Error::Shape(name.into()));
    }
    let ty = Type::from_id(t.ty).ok_or(Error::File(GgufError::TensorType(t.ty)))?;
    if ty.block_len() != 1 {
        // Norms and biases are float vectors; a quantized one is dequantized.
        if !n.is_multiple_of(ty.block_len()) {
            return Err(Error::Shape(name.into()));
        }
    }
    let mut v = vec![0.0; n];
    quant::dequantize(ty, file.tensor_bytes(t)?, &mut v);
    Ok(v)
}

impl<'a> Model<'a> {
    /// Loads the model described by a parsed GGUF file.
    pub fn load(file: &Gguf<'a>) -> Result<Model<'a>, Error> {
        let arch_name =
            file.get_str("general.architecture").ok_or(Error::Missing("general.architecture"))?;
        let arch = match arch_name {
            "llama" => Arch::Llama,
            "qwen2" => Arch::Qwen2,
            other => return Err(Error::Architecture(other.into())),
        };
        let dim = meta_u(file, arch_name, "embedding_length")?;
        let layers = meta_u(file, arch_name, "block_count")?;
        let heads = meta_u(file, arch_name, "attention.head_count")?;
        let kv_heads = meta_u(file, arch_name, "attention.head_count_kv").unwrap_or(heads);
        let ffn = meta_u(file, arch_name, "feed_forward_length")?;
        let train_ctx = meta_u(file, arch_name, "context_length").unwrap_or(2048);
        if heads == 0
            || kv_heads == 0
            || heads % kv_heads != 0
            || dim == 0
            || layers == 0
            || layers > 1024
        {
            return Err(Error::Missing("attention.head_count"));
        }
        let head_dim = meta_u(file, arch_name, "attention.key_length").unwrap_or(dim / heads);
        let rope_dim = meta_u(file, arch_name, "rope.dimension_count").unwrap_or(head_dim);
        if head_dim == 0
            || !head_dim.is_multiple_of(2)
            || rope_dim > head_dim
            || !rope_dim.is_multiple_of(2)
        {
            return Err(Error::Missing("rope.dimension_count"));
        }
        let mut key = String::from(arch_name);
        key.push_str(".attention.layer_norm_rms_epsilon");
        let eps = file.get_f32(&key).unwrap_or(1e-5);
        let mut key = String::from(arch_name);
        key.push_str(".rope.freq_base");
        let rope_base = file.get_f32(&key).unwrap_or(10000.0);

        let embed_info = file
            .tensor("token_embd.weight")
            .ok_or_else(|| Error::Tensor("token_embd.weight".into()))?;
        let vocab = embed_info.dims[1] as usize;
        let embed = Matrix::load(file, embed_info, dim, vocab)?;
        let config = Config {
            arch,
            dim,
            layers,
            heads,
            kv_heads,
            head_dim,
            ffn,
            vocab,
            train_ctx,
            eps,
            rope_base,
            rope_dim,
            rope_neox: arch == Arch::Qwen2,
        };

        let mat = |name: &str, cols: usize, rows: usize| -> Result<Matrix<'a>, Error> {
            let t = file.tensor(name).ok_or_else(|| Error::Tensor(name.into()))?;
            Matrix::load(file, t, cols, rows)
        };
        let mut blocks = Vec::new();
        blocks.try_reserve_exact(layers).map_err(|_| Error::Memory)?;
        let (qd, kvd) = (config.q_dim(), config.kv_dim());
        for l in 0..layers {
            let n = |s: &str| alloc::format!("blk.{l}.{s}");
            let bias = |s: &str, len: usize| -> Result<Option<Vec<f32>>, Error> {
                let name = n(s);
                if file.tensor(&name).is_some() {
                    floats(file, &name, len).map(Some)
                } else {
                    Ok(None)
                }
            };
            blocks.push(Layer {
                attn_norm: floats(file, &n("attn_norm.weight"), dim)?,
                wq: mat(&n("attn_q.weight"), dim, qd)?,
                wk: mat(&n("attn_k.weight"), dim, kvd)?,
                wv: mat(&n("attn_v.weight"), dim, kvd)?,
                bq: bias("attn_q.bias", qd)?,
                bk: bias("attn_k.bias", kvd)?,
                bv: bias("attn_v.bias", kvd)?,
                wo: mat(&n("attn_output.weight"), qd, dim)?,
                ffn_norm: floats(file, &n("ffn_norm.weight"), dim)?,
                gate: mat(&n("ffn_gate.weight"), dim, ffn)?,
                up: mat(&n("ffn_up.weight"), dim, ffn)?,
                down: mat(&n("ffn_down.weight"), ffn, dim)?,
            });
        }
        let out_norm = floats(file, "output_norm.weight", dim)?;
        let output = match file.tensor("output.weight") {
            Some(t) => Some(Matrix::load(file, t, dim, vocab)?),
            None => None,
        };
        // Rotation frequencies, divided by the per-pair factors of
        // Llama 3.1+ files (`rope_freqs.weight`) when present.
        let half = rope_dim / 2;
        let factors = match file.tensor("rope_freqs.weight") {
            Some(_) => Some(floats(file, "rope_freqs.weight", half)?),
            None => None,
        };
        let inv_freq = (0..half)
            .map(|i| {
                let f = pow64(rope_base as f64, -(2.0 * i as f64) / rope_dim as f64);
                match &factors {
                    Some(fs) => f / fs[i] as f64,
                    None => f,
                }
            })
            .collect();
        Ok(Model { config, embed, layers: blocks, out_norm, output, inv_freq })
    }

    /// Bytes of state a context of `ctx` tokens needs (the key/value cache).
    pub fn cache_bytes(&self, ctx: usize) -> usize {
        2 * self.config.layers * ctx * self.config.kv_dim() * 4
    }
}

/// The working state of one conversation: the key/value cache and the
/// buffers of a forward pass.
pub struct State {
    pub ctx: usize,
    /// Tokens already in the cache.
    pub pos: usize,
    x: Vec<f32>,
    xb: Vec<f32>,
    xq: QVec,
    q: Vec<f32>,
    k: Vec<f32>,
    v: Vec<f32>,
    att: Vec<f32>,
    attn_out: Vec<f32>,
    aq: QVec,
    h1: Vec<f32>,
    h2: Vec<f32>,
    hq: QVec,
    kcache: Vec<f32>,
    vcache: Vec<f32>,
    rot: Vec<(f32, f32)>,
    pub logits: Vec<f32>,
}

fn try_zeros(n: usize) -> Result<Vec<f32>, Error> {
    let mut v = Vec::new();
    v.try_reserve_exact(n).map_err(|_| Error::Memory)?;
    v.resize(n, 0.0);
    Ok(v)
}

impl State {
    /// State for up to `ctx` tokens.
    pub fn new(m: &Model, ctx: usize) -> Result<State, Error> {
        let c = &m.config;
        let cache = c
            .layers
            .checked_mul(ctx)
            .and_then(|v| v.checked_mul(c.kv_dim()))
            .ok_or(Error::Memory)?;
        Ok(State {
            ctx,
            pos: 0,
            x: try_zeros(c.dim)?,
            xb: try_zeros(c.dim)?,
            xq: QVec::new(c.dim),
            q: try_zeros(c.q_dim())?,
            k: try_zeros(c.kv_dim())?,
            v: try_zeros(c.kv_dim())?,
            att: try_zeros(ctx)?,
            attn_out: try_zeros(c.q_dim())?,
            aq: QVec::new(c.q_dim()),
            h1: try_zeros(c.ffn)?,
            h2: try_zeros(c.ffn)?,
            hq: QVec::new(c.ffn),
            kcache: try_zeros(cache)?,
            vcache: try_zeros(cache)?,
            rot: vec![(0.0, 1.0); c.rope_dim / 2],
            logits: try_zeros(c.vocab)?,
        })
    }

    /// Forgets the conversation.
    pub fn reset(&mut self) {
        self.pos = 0;
    }
}

fn rmsnorm(out: &mut [f32], x: &[f32], w: &[f32], eps: f32) {
    let ss = simd::dot(x, x) / x.len() as f32;
    let inv = 1.0 / sqrt(ss + eps);
    for i in 0..x.len() {
        out[i] = x[i] * inv * w[i];
    }
}

fn softmax(x: &mut [f32]) {
    let mut max = f32::NEG_INFINITY;
    for &v in x.iter() {
        if v > max {
            max = v;
        }
    }
    let mut sum = 0.0;
    for v in x.iter_mut() {
        *v = exp(*v - max);
        sum += *v;
    }
    simd::scale(x, 1.0 / sum);
}

fn rotate(x: &mut [f32], rot: &[(f32, f32)], neox: bool, head_dim: usize) {
    let half = rot.len();
    for head in x.chunks_exact_mut(head_dim) {
        for (i, &(s, c)) in rot.iter().enumerate() {
            let (a, b) = if neox { (i, i + half) } else { (2 * i, 2 * i + 1) };
            let (x0, x1) = (head[a], head[b]);
            head[a] = x0 * c - x1 * s;
            head[b] = x0 * s + x1 * c;
        }
    }
}

fn add(y: &mut [f32], b: &Option<Vec<f32>>) {
    if let Some(b) = b {
        for (v, a) in y.iter_mut().zip(b) {
            *v += *a;
        }
    }
}

impl Model<'_> {
    /// Runs one token at the next position of `s` and leaves the scores of
    /// every possible next token in `s.logits`. Returns false if the
    /// context is full.
    pub fn forward(&self, s: &mut State, token: u32) -> bool {
        self.step(s, token, true)
    }

    /// Like [`forward`](Self::forward), but without the scores, for prompt
    /// tokens before the last: the output layer, as many rows as the
    /// vocabulary, is a large part of the work of small models.
    pub fn feed(&self, s: &mut State, token: u32) -> bool {
        self.step(s, token, false)
    }

    fn step(&self, s: &mut State, token: u32, logits: bool) -> bool {
        let c = &self.config;
        if s.pos >= s.ctx || token as usize >= c.vocab {
            return false;
        }
        let pos = s.pos;
        let (hd, kvd) = (c.head_dim, c.kv_dim());
        self.embed.row(token as usize, &mut s.x);
        for (i, r) in s.rot.iter_mut().enumerate() {
            let (sn, cs) = sin_cos64(pos as f64 * self.inv_freq[i]);
            *r = (sn as f32, cs as f32);
        }
        let group = c.heads / c.kv_heads;
        let scale = 1.0 / sqrt(hd as f32);
        for (l, layer) in self.layers.iter().enumerate() {
            rmsnorm(&mut s.xb, &s.x, &layer.attn_norm, c.eps);
            if layer.wq.quantized() || layer.wk.quantized() || layer.wv.quantized() {
                s.xq.set(&s.xb);
            }
            layer.wq.matvec(&s.xb, &s.xq, &mut s.q);
            layer.wk.matvec(&s.xb, &s.xq, &mut s.k);
            layer.wv.matvec(&s.xb, &s.xq, &mut s.v);
            add(&mut s.q, &layer.bq);
            add(&mut s.k, &layer.bk);
            add(&mut s.v, &layer.bv);
            if c.rope_dim == hd {
                rotate(&mut s.q, &s.rot, c.rope_neox, hd);
                rotate(&mut s.k, &s.rot, c.rope_neox, hd);
            } else {
                for head in s.q.chunks_exact_mut(hd).chain(s.k.chunks_exact_mut(hd)) {
                    rotate(&mut head[..c.rope_dim], &s.rot, c.rope_neox, c.rope_dim);
                }
            }
            let base = l * s.ctx * kvd;
            s.kcache[base + pos * kvd..base + (pos + 1) * kvd].copy_from_slice(&s.k);
            s.vcache[base + pos * kvd..base + (pos + 1) * kvd].copy_from_slice(&s.v);
            for h in 0..c.heads {
                let qh = &s.q[h * hd..(h + 1) * hd];
                let kvo = (h / group) * hd;
                let att = &mut s.att[..=pos];
                for (t, a) in att.iter_mut().enumerate() {
                    let k = &s.kcache[base + t * kvd + kvo..base + t * kvd + kvo + hd];
                    *a = simd::dot(qh, k) * scale;
                }
                softmax(att);
                let out = &mut s.attn_out[h * hd..(h + 1) * hd];
                out.fill(0.0);
                for (t, &a) in att.iter().enumerate() {
                    simd::axpy(out, a, &s.vcache[base + t * kvd + kvo..base + t * kvd + kvo + hd]);
                }
            }
            if layer.wo.quantized() {
                s.aq.set(&s.attn_out);
            }
            layer.wo.matvec(&s.attn_out, &s.aq, &mut s.xb);
            for i in 0..c.dim {
                s.x[i] += s.xb[i];
            }
            rmsnorm(&mut s.xb, &s.x, &layer.ffn_norm, c.eps);
            if layer.gate.quantized() || layer.up.quantized() {
                s.xq.set(&s.xb);
            }
            layer.gate.matvec(&s.xb, &s.xq, &mut s.h1);
            layer.up.matvec(&s.xb, &s.xq, &mut s.h2);
            for i in 0..c.ffn {
                let g = s.h1[i];
                s.h1[i] = g / (1.0 + exp(-g)) * s.h2[i];
            }
            if layer.down.quantized() {
                s.hq.set(&s.h1);
            }
            layer.down.matvec(&s.h1, &s.hq, &mut s.xb);
            for i in 0..c.dim {
                s.x[i] += s.xb[i];
            }
        }
        s.pos += 1;
        if !logits {
            return true;
        }
        rmsnorm(&mut s.xb, &s.x, &self.out_norm, c.eps);
        let out = self.output.as_ref().unwrap_or(&self.embed);
        if out.quantized() {
            s.xq.set(&s.xb);
        }
        out.matvec(&s.xb, &s.xq, &mut s.logits);
        true
    }
}
