//! Content of static files. Only [Resource] metadata belongs to the plan.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};

use crate::Resource;

impl Resource {
    /// Names the file at `path` with the contents `data`.
    pub fn new(path: String, data: &[u8]) -> Self {
        let mut sha256 = String::with_capacity(64);
        for byte in Sha256::digest(data) {
            let _ = write!(sha256, "{byte:02x}");
        }
        let size = data.len() as u64;
        Self { path, size, sha256 }
    }
}

/// Immutable contents, indexed by digest. The store has no serialized form.
#[derive(Clone, Default)]
pub struct ResourceStore {
    contents: BTreeMap<String, Arc<[u8]>>,
}

impl ResourceStore {
    /// Store the contents once, even if several paths point at identical files.
    pub fn insert(&mut self, path: String, data: Arc<[u8]>) -> Resource {
        let resource = Resource::new(path, &data);
        self.contents.entry(resource.sha256.clone()).or_insert(data);
        resource
    }

    /// Look up the immutable data if both digest and size match.
    pub fn get(&self, resource: &Resource) -> Option<&[u8]> {
        let bytes = self.contents.get(&resource.sha256)?;
        (bytes.len() as u64 == resource.size).then_some(bytes)
    }
}
