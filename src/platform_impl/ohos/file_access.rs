//! Resolve selected file URIs and request persistent permissions when supported.
//!
//! File access depends on the OS granting URI permissions and, for persistent
//! grants, the application holding `ohos.permission.FILE_ACCESS_PERSIST`.
//! Without persistence, temporary picker grants remain valid for the session.

use std::path::PathBuf;

pub use ohos_fileshare_binding as permissions;
use permissions::PolicyInfo;

/// Resolve picker URIs to local paths and best-effort persist/activate access.
pub fn persist_paths(uris: &[String], writable: bool) -> Result<Vec<PathBuf>, String> {
    if uris.is_empty() {
        return Ok(Vec::new());
    }
    let paths = uris
        .iter()
        .map(|uri| {
            super::drag_drop::file_path(uri)
                .filter(|path| path.is_absolute())
                .ok_or_else(|| format!("Cannot resolve selected file URI: {uri}"))
        })
        .collect::<Result<Vec<_>, _>>()?;
    let mut policies: Vec<_> = uris
        .iter()
        .map(|uri| PolicyInfo {
            uri: uri.clone(),
            // OperationMode: READ_MODE = 1, WRITE_MODE = 2.
            operation_mode: if writable { 3 } else { 1 },
        })
        .collect();
    let should_activate = match permissions::persist_permission(&policies) {
        Ok(()) => true,
        Err(error) => {
            tracing::warn!("Cannot persist selected file permissions: {error}");
            let failed = error.policy_errors();
            if failed.is_empty() {
                false
            } else {
                policies.retain(|policy| !failed.iter().any(|item| item.uri == policy.uri));
                !policies.is_empty()
            }
        },
    };
    if should_activate {
        if let Err(error) = permissions::activate_permission(&policies) {
            tracing::warn!("Cannot activate selected file permissions: {error}");
        }
    }
    Ok(paths)
}
