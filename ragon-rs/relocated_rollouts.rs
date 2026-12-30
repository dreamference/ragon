use std::path::PathBuf;

use codex_protocol::protocol::ThreadHistoryMode;
use codex_rollout::{ARCHIVED_SESSIONS_SUBDIR, SESSIONS_SUBDIR};
use codex_rollout::{existing_rollout_path, read_session_meta_line, rollout_id_from_path};
use codex_state::ThreadMetadata;

use super::super::LocalThreadStore;
use super::super::helpers::scoped_rollout_path;

/// Finds the exact saved rollout in a copied home, preserving the SQLite selection.
pub(crate) async fn recover_relocated_rollout(
    store: &LocalThreadStore,
    metadata: &ThreadMetadata,
) -> Option<PathBuf> {
    if metadata.history_mode != ThreadHistoryMode::Paginated {
        return None;
    }
    let old = &metadata.rollout_path;
    let base = old
        .ancestors()
        .skip(1)
        .find(|path| path.ends_with(SESSIONS_SUBDIR) || path.ends_with(ARCHIVED_SESSIONS_SUBDIR))?;
    let relative = old.strip_prefix(base.parent()?).ok()?;
    let home = &store.config.codex_home;
    let candidate = home.join(relative);
    if candidate == *old || existing_rollout_path(old).await.is_some() {
        return None;
    }
    let path = existing_rollout_path(&candidate).await?;
    let canonical = scoped_rollout_path(home.join(base.file_name()?), &path, "session").ok()?;
    if rollout_id_from_path(&canonical)? != rollout_id_from_path(old)? {
        return None;
    }
    let session = read_session_meta_line(&path).await.ok()?;
    (session.meta.id == metadata.id && session.meta.history_mode == ThreadHistoryMode::Paginated)
        .then_some(path)
}
