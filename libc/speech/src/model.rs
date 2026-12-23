//! The Whisper-type encoder-decoder transformer.
//!
//! Encoder: two convolutions over the spectrogram (width 3, the second with
//! stride 2), GELU after each, sinusoidal positions, `n_audio_layer`
//! pre-norm blocks (self-attention, then a two-layer GELU network), a final
//! layer norm. Decoder: token and learned position embeddings,
//! `n_text_layer` blocks of causal self-attention, attention over the
//! encoder's output and the GELU network, a final layer norm, and scores
//! against the token embeddings. Keys have no bias; queries, values and
//! outputs do.
//!
//! Tensor names (GGUF, dims innermost first, as `foddi-llm` reads them):
//! `enc.conv1.weight` [3 n_mels, d] (column `c * 3 + k`), `enc.conv1.bias`,
//! `enc.conv2.weight` [3 d, d], `enc.conv2.bias`, `enc.ln_post.{weight,bias}`,
//! `dec.tok_emb` [d, n_vocab], `dec.pos_emb` [d, n_text_ctx],
//! `dec.ln.{weight,bias}`, and per block `{enc,dec}.blk.N.` with
//! `attn_ln.{weight,bias}`, `attn.{q,k,v,o}.weight`, `attn.{q,v,o}.bias`,
//! `mlp_ln.{weight,bias}`, `mlp.up.{weight,bias}`, `mlp.down.{weight,bias}`,
//! and for the decoder `cross_ln.*` and `cross.*` like `attn`.

use alloc::format;
use alloc::string::String;
use alloc::vec;
use alloc::vec::Vec;
use foddi_llm::gguf::{Error as GgufError, Gguf};
use foddi_llm::math::{exp, ln64, sin_cos64, sqrt};
use foddi_llm::quant::{self, QVec, Type};
use foddi_llm::simd;

use crate::mel::Mel;
use crate::vocab::Vocab;

#[derive(Debug)]
pub enum Error {
    File(GgufError),
    Missing(&'static str),
    Tensor(String),
    Shape(String),
    Memory,
    /// The language is not one the model knows.
    Language,
}

/// A weight matrix of `rows` x `cols`, kept as the file has it when it is
/// quantized, converted to f32 otherwise.
pub struct Matrix<'a> {
    rows: usize,
    cols: usize,
    ty: Type,
    blocks: &'a [u8],
    floats: Vec<f32>,
}

impl<'a> Matrix<'a> {
    fn load(file: &Gguf<'a>, name: &str, cols: usize, rows: usize) -> Result<Matrix<'a>, Error> {
        let t = file.tensor(name).ok_or_else(|| Error::Tensor(name.into()))?;
        if t.dims[0] as usize != cols || t.elements() != (cols * rows) as u64 {
            return Err(Error::Shape(name.into()));
        }
        let ty = Type::from_id(t.ty).ok_or(Error::File(GgufError::TensorType(t.ty)))?;
        let bytes = file.tensor_bytes(t).map_err(Error::File)?;
        if matches!(ty, Type::F32 | Type::F16 | Type::BF16) {
            let mut v = Vec::new();
            v.try_reserve_exact(cols * rows).map_err(|_| Error::Memory)?;
            v.resize(cols * rows, 0.0);
            quant::dequantize(ty, bytes, &mut v);
            Ok(Matrix { rows, cols, ty: Type::F32, blocks: &[], floats: v })
        } else {
            if !cols.is_multiple_of(32) {
                return Err(Error::Shape(name.into()));
            }
            Ok(Matrix { rows, cols, ty, blocks: bytes, floats: Vec::new() })
        }
    }

    /// `out[i] = M xs[i]` for every row `xs[i]` of `xs`.
    fn apply(&self, xs: &[f32], out: &mut [f32]) {
        let n = xs.len() / self.cols;
        if self.blocks.is_empty() {
            for i in 0..n {
                let x = &xs[i * self.cols..(i + 1) * self.cols];
                for r in 0..self.rows {
                    out[i * self.rows + r] =
                        simd::dot(&self.floats[r * self.cols..(r + 1) * self.cols], x);
                }
            }
        } else {
            let rb = self.ty.row_bytes(self.cols);
            let mut q = QVec::new(self.cols);
            for i in 0..n {
                q.set(&xs[i * self.cols..(i + 1) * self.cols]);
                for r in 0..self.rows {
                    out[i * self.rows + r] =
                        quant::dot_row(self.ty, &self.blocks[r * rb..(r + 1) * rb], &q);
                }
            }
        }
    }

    /// Row `r` as f32 values.
    fn row(&self, r: usize, out: &mut [f32]) {
        if self.blocks.is_empty() {
            out.copy_from_slice(&self.floats[r * self.cols..(r + 1) * self.cols]);
        } else {
            let rb = self.ty.row_bytes(self.cols);
            quant::dequantize(self.ty, &self.blocks[r * rb..(r + 1) * rb], out);
        }
    }
}

fn floats(file: &Gguf, name: &str, n: usize) -> Result<Vec<f32>, Error> {
    let t = file.tensor(name).ok_or_else(|| Error::Tensor(name.into()))?;
    if t.elements() != n as u64 {
        return Err(Error::Shape(name.into()));
    }
    let ty = Type::from_id(t.ty).ok_or(Error::File(GgufError::TensorType(t.ty)))?;
    let mut v = vec![0.0; n];
    quant::dequantize(ty, file.tensor_bytes(t).map_err(Error::File)?, &mut v);
    Ok(v)
}

struct Linear<'a> {
    w: Matrix<'a>,
    b: Option<Vec<f32>>,
}

impl<'a> Linear<'a> {
    fn load(
        f: &Gguf<'a>,
        name: &str,
        cols: usize,
        rows: usize,
        bias: bool,
    ) -> Result<Linear<'a>, Error> {
        let w = Matrix::load(f, &format!("{name}.weight"), cols, rows)?;
        let b = if bias { Some(floats(f, &format!("{name}.bias"), rows)?) } else { None };
        Ok(Linear { w, b })
    }

    /// The layer applied to each row of `xs`.
    fn run(&self, xs: &[f32]) -> Vec<f32> {
        let n = xs.len() / self.w.cols;
        let mut out = vec![0.0; n * self.w.rows];
        self.w.apply(xs, &mut out);
        if let Some(b) = &self.b {
            for row in out.chunks_exact_mut(self.w.rows) {
                for (o, &bb) in row.iter_mut().zip(b) {
                    *o += bb;
                }
            }
        }
        out
    }
}

struct Norm {
    w: Vec<f32>,
    b: Vec<f32>,
}

impl Norm {
    fn load(f: &Gguf, name: &str, d: usize) -> Result<Norm, Error> {
        Ok(Norm {
            w: floats(f, &format!("{name}.weight"), d)?,
            b: floats(f, &format!("{name}.bias"), d)?,
        })
    }

    fn run(&self, xs: &[f32]) -> Vec<f32> {
        let d = self.w.len();
        let mut out = vec![0.0; xs.len()];
        for (x, o) in xs.chunks_exact(d).zip(out.chunks_exact_mut(d)) {
            let mean = x.iter().sum::<f32>() / d as f32;
            let var = x.iter().map(|v| (v - mean) * (v - mean)).sum::<f32>() / d as f32;
            let inv = 1.0 / sqrt(var + 1e-5);
            for i in 0..d {
                o[i] = (x[i] - mean) * inv * self.w[i] + self.b[i];
            }
        }
        out
    }
}

/// erf by Abramowitz and Stegun 7.1.26 (error below 1.5e-7).
fn erf(x: f32) -> f32 {
    let s = if x < 0.0 { -1.0 } else { 1.0 };
    let a = x.abs();
    let t = 1.0 / (1.0 + 0.327_591_1 * a);
    let y = 1.0
        - (((((1.061_405_4 * t - 1.453_152_1) * t) + 1.421_413_7) * t - 0.284_496_74) * t
            + 0.254_829_6)
            * t
            * exp(-a * a);
    s * y
}

fn gelu(v: &mut [f32]) {
    for x in v.iter_mut() {
        *x = 0.5 * *x * (1.0 + erf(*x * core::f32::consts::FRAC_1_SQRT_2));
    }
}

struct Attention<'a> {
    q: Linear<'a>,
    k: Linear<'a>,
    v: Linear<'a>,
    o: Linear<'a>,
}

impl<'a> Attention<'a> {
    fn load(f: &Gguf<'a>, name: &str, d: usize) -> Result<Attention<'a>, Error> {
        Ok(Attention {
            q: Linear::load(f, &format!("{name}.q"), d, d, true)?,
            k: Linear::load(f, &format!("{name}.k"), d, d, false)?,
            v: Linear::load(f, &format!("{name}.v"), d, d, true)?,
            o: Linear::load(f, &format!("{name}.o"), d, d, true)?,
        })
    }
}

/// Attention of queries `q` (rows of `d`) over keys and values `k`, `v`;
/// with `causal`, query `i` (at position `first + i`) sees keys `..= first + i`.
fn attend(
    q: &[f32],
    k: &[f32],
    v: &[f32],
    d: usize,
    heads: usize,
    causal: Option<usize>,
) -> Vec<f32> {
    let hd = d / heads;
    let nq = q.len() / d;
    let nk = k.len() / d;
    let scale = 1.0 / sqrt(hd as f32);
    let mut out = vec![0.0; q.len()];
    let mut w = vec![0.0f32; nk];
    for i in 0..nq {
        let last = match causal {
            Some(first) => (first + i + 1).min(nk),
            None => nk,
        };
        for h in 0..heads {
            let qi = &q[i * d + h * hd..i * d + (h + 1) * hd];
            let mut top = f32::MIN;
            for j in 0..last {
                w[j] = simd::dot(qi, &k[j * d + h * hd..j * d + (h + 1) * hd]) * scale;
                top = top.max(w[j]);
            }
            let mut sum = 0.0;
            for wj in w[..last].iter_mut() {
                *wj = exp(*wj - top);
                sum += *wj;
            }
            let o = &mut out[i * d + h * hd..i * d + (h + 1) * hd];
            for j in 0..last {
                simd::axpy(o, w[j] / sum, &v[j * d + h * hd..j * d + (h + 1) * hd]);
            }
        }
    }
    out
}

struct Mlp<'a> {
    up: Linear<'a>,
    down: Linear<'a>,
}

impl<'a> Mlp<'a> {
    fn load(f: &Gguf<'a>, name: &str, d: usize) -> Result<Mlp<'a>, Error> {
        Ok(Mlp {
            up: Linear::load(f, &format!("{name}.up"), d, 4 * d, true)?,
            down: Linear::load(f, &format!("{name}.down"), 4 * d, d, true)?,
        })
    }

    fn run(&self, x: &[f32]) -> Vec<f32> {
        let mut h = self.up.run(x);
        gelu(&mut h);
        self.down.run(&h)
    }
}

struct EncBlock<'a> {
    attn_ln: Norm,
    attn: Attention<'a>,
    mlp_ln: Norm,
    mlp: Mlp<'a>,
}

struct DecBlock<'a> {
    attn_ln: Norm,
    attn: Attention<'a>,
    cross_ln: Norm,
    cross: Attention<'a>,
    mlp_ln: Norm,
    mlp: Mlp<'a>,
}

fn add(x: &mut [f32], y: &[f32]) {
    for (a, b) in x.iter_mut().zip(y) {
        *a += *b;
    }
}

/// Sizes from the file's metadata.
#[derive(Clone, Copy, Debug)]
pub struct Config {
    pub n_mels: usize,
    pub n_audio_ctx: usize,
    pub n_audio_state: usize,
    pub n_audio_head: usize,
    pub n_audio_layer: usize,
    pub n_text_ctx: usize,
    pub n_text_state: usize,
    pub n_text_head: usize,
    pub n_text_layer: usize,
    pub n_vocab: usize,
}

pub struct Model<'a> {
    pub config: Config,
    pub vocab: Vocab,
    conv1: Linear<'a>,
    conv2: Linear<'a>,
    enc: Vec<EncBlock<'a>>,
    ln_post: Norm,
    tok_emb: Matrix<'a>,
    pos_emb: Vec<f32>,
    dec: Vec<DecBlock<'a>>,
    ln: Norm,
}

/// The encoder's output for one piece of sound.
pub struct Audio {
    pub positions: usize,
    pub data: Vec<f32>,
}

/// Decoding state: the tokens so far and the keys and values of every layer.
pub struct Decoder {
    tokens: Vec<u32>,
    self_k: Vec<Vec<f32>>,
    self_v: Vec<Vec<f32>>,
    cross_k: Vec<Vec<f32>>,
    cross_v: Vec<Vec<f32>>,
    pub logits: Vec<f32>,
}

/// The sinusoidal positions of the encoder: `[sin(t f_i)..., cos(t f_i)...]`
/// with `f_i = 10000^(-i / (d/2 - 1))`.
pub fn sinusoids(positions: usize, d: usize) -> Vec<f32> {
    let half = d / 2;
    let inc = ln64(10000.0) / (half as f64 - 1.0);
    let mut out = vec![0.0; positions * d];
    for t in 0..positions {
        for i in 0..half {
            let f = foddi_llm::math::exp64(-inc * i as f64);
            let (s, c) = sin_cos64(t as f64 * f);
            out[t * d + i] = s as f32;
            out[t * d + half + i] = c as f32;
        }
    }
    out
}

impl<'a> Model<'a> {
    pub fn load(f: &Gguf<'a>) -> Result<Model<'a>, Error> {
        let u = |k: &'static str| -> Result<usize, Error> {
            f.get_u64(k).map(|v| v as usize).ok_or(Error::Missing(k))
        };
        let c = Config {
            n_mels: u("whisper.n_mels")?,
            n_audio_ctx: u("whisper.n_audio_ctx")?,
            n_audio_state: u("whisper.n_audio_state")?,
            n_audio_head: u("whisper.n_audio_head")?,
            n_audio_layer: u("whisper.n_audio_layer")?,
            n_text_ctx: u("whisper.n_text_ctx")?,
            n_text_state: u("whisper.n_text_state")?,
            n_text_head: u("whisper.n_text_head")?,
            n_text_layer: u("whisper.n_text_layer")?,
            n_vocab: u("whisper.n_vocab")?,
        };
        if c.n_audio_state != c.n_text_state
            || c.n_audio_head == 0
            || c.n_text_head == 0
            || !c.n_audio_state.is_multiple_of(c.n_audio_head)
            || !c.n_text_state.is_multiple_of(c.n_text_head)
            || c.n_audio_state < 4
        {
            return Err(Error::Shape("whisper sizes".into()));
        }
        let vocab = Vocab::load(f)?;
        if vocab.len() != c.n_vocab {
            return Err(Error::Shape("tokenizer.ggml.tokens".into()));
        }
        let d = c.n_audio_state;
        let mut enc = Vec::new();
        for i in 0..c.n_audio_layer {
            let p = format!("enc.blk.{i}");
            enc.push(EncBlock {
                attn_ln: Norm::load(f, &format!("{p}.attn_ln"), d)?,
                attn: Attention::load(f, &format!("{p}.attn"), d)?,
                mlp_ln: Norm::load(f, &format!("{p}.mlp_ln"), d)?,
                mlp: Mlp::load(f, &format!("{p}.mlp"), d)?,
            });
        }
        let mut dec = Vec::new();
        for i in 0..c.n_text_layer {
            let p = format!("dec.blk.{i}");
            dec.push(DecBlock {
                attn_ln: Norm::load(f, &format!("{p}.attn_ln"), d)?,
                attn: Attention::load(f, &format!("{p}.attn"), d)?,
                cross_ln: Norm::load(f, &format!("{p}.cross_ln"), d)?,
                cross: Attention::load(f, &format!("{p}.cross"), d)?,
                mlp_ln: Norm::load(f, &format!("{p}.mlp_ln"), d)?,
                mlp: Mlp::load(f, &format!("{p}.mlp"), d)?,
            });
        }
        Ok(Model {
            conv1: Linear::load(f, "enc.conv1", 3 * c.n_mels, d, true)?,
            conv2: Linear::load(f, "enc.conv2", 3 * d, d, true)?,
            enc,
            ln_post: Norm::load(f, "enc.ln_post", d)?,
            tok_emb: Matrix::load(f, "dec.tok_emb", d, c.n_vocab)?,
            pos_emb: floats(f, "dec.pos_emb", d * c.n_text_ctx)?,
            dec,
            ln: Norm::load(f, "dec.ln", d)?,
            config: c,
            vocab,
        })
    }

    /// Runs the encoder over `mel` (at most `2 n_audio_ctx` frames are used).
    pub fn encode(&self, mel: &Mel) -> Audio {
        let c = &self.config;
        let d = c.n_audio_state;
        let frames = mel.frames.min(2 * c.n_audio_ctx);
        // First convolution: width 3, padding 1, columns c * 3 + k.
        let mut cols = vec![0.0; frames * 3 * c.n_mels];
        for t in 0..frames {
            for k in 0..3 {
                let s = t as isize + k as isize - 1;
                if s < 0 || s >= frames as isize {
                    continue;
                }
                let f = mel.frame(s as usize);
                for ch in 0..c.n_mels {
                    cols[t * 3 * c.n_mels + ch * 3 + k] = f[ch];
                }
            }
        }
        let mut x = self.conv1.run(&cols);
        gelu(&mut x);
        // Second convolution: width 3, padding 1, stride 2.
        let positions = if frames == 0 { 0 } else { (frames - 1) / 2 + 1 };
        let mut cols = vec![0.0; positions * 3 * d];
        for t in 0..positions {
            for k in 0..3 {
                let s = (2 * t) as isize + k as isize - 1;
                if s < 0 || s >= frames as isize {
                    continue;
                }
                for ch in 0..d {
                    cols[t * 3 * d + ch * 3 + k] = x[s as usize * d + ch];
                }
            }
        }
        let mut x = self.conv2.run(&cols);
        gelu(&mut x);
        add(&mut x, &sinusoids(positions, d));
        for b in &self.enc {
            let h = b.attn_ln.run(&x);
            let a = attend(
                &b.attn.q.run(&h),
                &b.attn.k.run(&h),
                &b.attn.v.run(&h),
                d,
                c.n_audio_head,
                None,
            );
            add(&mut x, &b.attn.o.run(&a));
            let h = b.mlp_ln.run(&x);
            add(&mut x, &b.mlp.run(&h));
        }
        Audio { positions, data: self.ln_post.run(&x) }
    }

    /// A decoder over `audio`, before any token.
    pub fn decoder(&self, audio: &Audio) -> Decoder {
        let mut ck = Vec::new();
        let mut cv = Vec::new();
        for b in &self.dec {
            ck.push(b.cross.k.run(&audio.data));
            cv.push(b.cross.v.run(&audio.data));
        }
        let n = self.dec.len();
        Decoder {
            tokens: Vec::new(),
            self_k: vec![Vec::new(); n],
            self_v: vec![Vec::new(); n],
            cross_k: ck,
            cross_v: cv,
            logits: vec![0.0; self.config.n_vocab],
        }
    }

    /// Feeds one token; afterwards `s.logits` scores the next one.
    /// Returns false when the text context is full.
    pub fn feed(&self, s: &mut Decoder, token: u32) -> bool {
        let c = &self.config;
        let d = c.n_text_state;
        let pos = s.tokens.len();
        if pos >= c.n_text_ctx || token as usize >= c.n_vocab {
            return false;
        }
        s.tokens.push(token);
        let mut x = vec![0.0; d];
        self.tok_emb.row(token as usize, &mut x);
        add(&mut x, &self.pos_emb[pos * d..(pos + 1) * d]);
        for (i, b) in self.dec.iter().enumerate() {
            let h = b.attn_ln.run(&x);
            let q = b.attn.q.run(&h);
            s.self_k[i].extend_from_slice(&b.attn.k.run(&h));
            s.self_v[i].extend_from_slice(&b.attn.v.run(&h));
            let a = attend(&q, &s.self_k[i], &s.self_v[i], d, c.n_text_head, None);
            add(&mut x, &b.attn.o.run(&a));
            let h = b.cross_ln.run(&x);
            let q = b.cross.q.run(&h);
            let a = attend(&q, &s.cross_k[i], &s.cross_v[i], d, c.n_text_head, None);
            add(&mut x, &b.cross.o.run(&a));
            let h = b.mlp_ln.run(&x);
            add(&mut x, &b.mlp.run(&h));
        }
        let h = self.ln.run(&x);
        self.tok_emb.apply(&h, &mut s.logits);
        true
    }

    /// The prompt for plain transcription in `lang`, without timestamps.
    pub fn prompt(&self, lang: &str) -> Result<[u32; 4], Error> {
        let v = &self.vocab;
        let l = v.language(lang).ok_or(Error::Language)?;
        Ok([v.sot, l, v.transcribe, v.no_timestamps])
    }

    /// Greedy transcription of `audio` in `lang`: the text tokens, at most
    /// `max` of them. Special tokens other than the end are never chosen,
    /// and the first token is neither the end nor a lone space.
    pub fn transcribe(&self, audio: &Audio, lang: &str, max: usize) -> Result<Vec<u32>, Error> {
        let mut s = self.decoder(audio);
        for t in self.prompt(lang)? {
            self.feed(&mut s, t);
        }
        let v = &self.vocab;
        let mut out = Vec::new();
        while out.len() < max {
            let mut best = (f32::MIN, v.eot);
            for (i, &l) in s.logits.iter().enumerate() {
                let i = i as u32;
                if i > v.eot {
                    continue;
                }
                if out.is_empty() && (i == v.eot || Some(i) == v.space) {
                    continue;
                }
                if l > best.0 {
                    best = (l, i);
                }
            }
            if best.1 == v.eot {
                break;
            }
            out.push(best.1);
            if !self.feed(&mut s, best.1) {
                break;
            }
        }
        Ok(out)
    }
}

/// Sound to text in one call: spectrogram, encoder, greedy decoding.
pub fn transcribe(model: &Model, samples: &[f32], lang: &str) -> Result<String, Error> {
    let mel = crate::mel::log_mel(samples, model.config.n_mels);
    let audio = model.encode(&mel);
    let ids = model.transcribe(&audio, lang, model.config.n_text_ctx / 2)?;
    Ok(model.vocab.text(&ids))
}
