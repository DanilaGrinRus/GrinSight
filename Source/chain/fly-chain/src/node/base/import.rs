//! A point file chosen by the owner.
use super::{NotTaken, Place};
use crate::{files::read_whole, node::{checkpoints::checkpoint_path, Node}};
use base_point::{Refused, MAX_FILE};
use serde_json::{json, Value};
use std::path::{Component, Path};

/// On Windows only a file on a drive: no share, no device, no other stream.
fn local(path: &Path) -> bool {
    let plain = path.components().all(|part| match part {
        Component::ParentDir => false,
        Component::Normal(name) => !cfg!(windows) || !name.to_string_lossy().contains(':'),
        _ => true,
    });
    #[cfg(windows)]
    let plain = plain && matches!(path.components().next(), Some(Component::Prefix(p))
        if matches!(p.kind(), std::path::Prefix::Disk(_) | std::path::Prefix::VerbatimDisk(_)));
    plain
}

impl Place {
    pub(in crate::node) fn name(self) -> &'static str {
        match self {
            Self::InForce => "in_force",
            Self::WaitingHeaders => "waiting_headers",
            Self::AheadOfClock => "ahead_of_clock",
            Self::OtherBranch => "other_branch",
            Self::BelowStart => "below_start",
        }
    }
}

impl NotTaken {
    /// Names for the windows. The wallet is as it was.
    pub(in crate::node) fn name(&self) -> &'static str {
        match self {
            Self::Refused(Refused::Retired) => "point_retired",
            Self::Refused(Refused::Unbalanced) => "point_unbalanced",
            Self::Refused(_) => "point_refused",
            Self::Described => "point_described",
            Self::OtherBranch => "point_other_branch",
            Self::NotBetter => "point_not_better",
            Self::Storage(_) => "point_storage",
        }
    }
}

impl Node {
    pub(in crate::node) fn import_point(&mut self, data: &Value) -> Result<Value, String> {
        let path = checkpoint_path(data, "file_path")?;
        if !local(path) {
            return Err("point_path".into());
        }
        let bytes = match read_whole(path, MAX_FILE) {
            Ok(Some(bytes)) => bytes,
            Err(error) if error.kind() == std::io::ErrorKind::InvalidData => return Err("point_refused".into()),
            _ => return Err("point_unreadable".into()),
        };
        let place = self.gpu_point.offer(&bytes, None, &self.chain, crate::node::clock_ms() / 1000)
            .map_err(|why| {
                if let NotTaken::Storage(error) = &why {
                    fly_debug_log::dlog!(Chain, Info, "point not stored: {}", error.kind());
                }
                why.name().to_owned()
            })?;
        self.ranges.follow_point(self.gpu_point.boundary(&self.chain));
        Ok(json!({"state": place.name(), "point": self.gpu_point.report(&self.chain, crate::node::clock_ms() / 1000)}))
    }
}
