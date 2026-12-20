//! Content of static files. Only [Resource] metadata belongs to the plan.

use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::sync::Arc;

use sha2::{Digest as _, Sha256};

use crate::Resource;

/// Immutable contents, indexed by digest. The store has no serialized form.
#[derive(Clone, Default)]
pub struct ResourceStore {
    contents: BTreeMap<String, Arc<[u8]>>,
}

impl ResourceStore {
    /// Store the contents once, even if several paths point at identical files.
    pub fn insert(&mut self, path: String, data: Arc<[u8]>) -> Resource {
        let mut sha256 = String::with_capacity(64);
        for byte in Sha256::digest(&data) {
            let _ = write!(sha256, "{byte:02x}");
        }
        let size = data.len() as u64;
        self.contents.entry(sha256.clone()).or_insert(data);
        Resource { path, size, sha256 }
    }

    /// Look up the immutable data if both digest and size match.
    pub fn get(&self, resource: &Resource) -> Option<&[u8]> {
        let bytes = self.contents.get(&resource.sha256)?;
        (bytes.len() as u64 == resource.size).then_some(bytes)
    }
}
