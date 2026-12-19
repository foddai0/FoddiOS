//! Where a repository lives. A destination (a folder, WebDAV, S3, a cloud
//! drive) implements [`Store`]; nothing else is needed.

use crate::Error;
use alloc::collections::BTreeMap;
use alloc::string::String;
use alloc::vec::Vec;

/// A flat set of named objects. Names use `/` between parts (`data/3f/...`);
/// a destination may map them to folders. Objects are written once and
/// never changed, except that writing the same name with the same bytes
/// again must succeed.
pub trait Store {
    /// Writes an object whole. It must be readable by its name only when
    /// the call has succeeded (write to a temporary name and rename, or an
    /// atomic upload).
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error>;
    /// Reads an object whole; `Error::NotFound` if it does not exist.
    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error>;
    /// Reads `len` bytes at `offset` (an HTTP range request on the network).
    fn get_range(&mut self, name: &str, offset: u64, len: usize) -> Result<Vec<u8>, Error> {
        let all = self.get(name)?;
        let start = usize::try_from(offset).map_err(|_| Error::Corrupt("range past the end"))?;
        all.get(start..start.saturating_add(len))
            .map(Vec::from)
            .ok_or(Error::Corrupt("range past the end"))
    }
    /// The names of all objects that start with `prefix`, in any order.
    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error>;
    /// Removes an object; removing a missing one is not an error.
    fn delete(&mut self, name: &str) -> Result<(), Error>;
}

/// A store in memory, for tests and as a staging area.
#[derive(Default, Clone)]
pub struct MemStore {
    pub objects: BTreeMap<String, Vec<u8>>,
    /// Counts of calls, so tests can check that work was skipped.
    pub puts: usize,
    pub gets: usize,
}

impl Store for MemStore {
    fn put(&mut self, name: &str, data: &[u8]) -> Result<(), Error> {
        self.puts += 1;
        self.objects.insert(String::from(name), Vec::from(data));
        Ok(())
    }
    fn get(&mut self, name: &str) -> Result<Vec<u8>, Error> {
        self.gets += 1;
        self.objects.get(name).cloned().ok_or_else(|| Error::NotFound(String::from(name)))
    }
    fn list(&mut self, prefix: &str) -> Result<Vec<String>, Error> {
        Ok(self.objects.keys().filter(|k| k.starts_with(prefix)).cloned().collect())
    }
    fn delete(&mut self, name: &str) -> Result<(), Error> {
        self.objects.remove(name);
        Ok(())
    }
}

/// The name of the object part after the last `/`.
pub fn base_name(name: &str) -> &str {
    name.rsplit('/').next().unwrap_or(name)
}
