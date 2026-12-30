//! The folder a plugin keeps from one call to the next (`"data": "plugin-data"`) is shared by every
//! project and every host of this user. One program works in it at a time: a plugin reads what is
//! there and writes it back without losing what another call wrote in between. Left to the plugins,
//! each would need locks of its own, and WebAssembly has none.

use crate::plugin_process::PluginConfirmHandler;
use crate::plugin_proxy::blocking;
use anyhow::{Context, Result};
use rmcp::model::{ElicitResult, ElicitationAction};
use std::fs::File;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, Weak};

/// The folder as one running plugin has it. Its calls share the turn: they go to one program, and
/// the one that waits there for a person's answer could not be told it while another held on.
#[derive(Default)]
pub(crate) struct Folder {
    held: tokio::sync::Mutex<Weak<File>>,
}

impl Folder {
    async fn enter(&self, lock: &Path) -> Result<Arc<File>> {
        let mut held = self.held.lock().await;
        if let Some(file) = held.upgrade() {
            return Ok(file);
        }
        let lock = lock.to_path_buf();
        // The operating system queues those who wait, and ends the turn of a host that is killed.
        let wait = blocking(move || {
            let mut open = File::options();
            open.create(true).truncate(false).write(true);
            let file = open.open(&lock);
            file.and_then(|file| file.lock().map(|()| file))
                .with_context(|| format!("lock {}", lock.display()))
        });
        let file = Arc::new(wait.await?);
        *held = Arc::downgrade(&file);
        Ok(file)
    }
}

/// A call's part in it, over when this is dropped.
pub(crate) struct FolderTurn(Arc<Turn>);

struct Turn {
    folder: Arc<Folder>,
    lock: PathBuf,
    held: Mutex<Option<Arc<File>>>,
}

impl FolderTurn {
    /// Waits until no other program works in the folder at `path`.
    pub async fn take(folder: &Arc<Folder>, path: &Path) -> Result<Self> {
        let lock = path.with_extension("lock");
        let held = folder.enter(&lock).await?;
        Ok(Self(Arc::new(Turn {
            folder: folder.clone(),
            lock,
            held: Mutex::new(Some(held)),
        })))
    }

    /// `ask`, with the folder free for others for as long as the person thinks about it.
    pub fn free_while_asking(&self, ask: PluginConfirmHandler) -> PluginConfirmHandler {
        let turn = self.0.clone();
        Arc::new(move |question| {
            let (turn, ask) = (turn.clone(), ask.clone());
            Box::pin(async move {
                turn.set(None);
                let answer = ask(question).await;
                match turn.folder.enter(&turn.lock).await {
                    Ok(file) => turn.set(Some(file)),
                    // Nothing may be written without the turn.
                    Err(err) => {
                        eprintln!("nexteda-host warning: {err:#}");
                        return ElicitResult::new(ElicitationAction::Cancel);
                    }
                }
                answer
            })
        })
    }
}

impl Drop for FolderTurn {
    fn drop(&mut self) {
        self.0.set(None);
    }
}

impl Turn {
    fn set(&self, held: Option<Arc<File>>) {
        *self.held.lock().unwrap_or_else(|p| p.into_inner()) = held;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rmcp::model::{ElicitRequestParams, ElicitationSchema};
    use std::time::Duration;

    fn asking(ask: impl Fn() -> ElicitationAction + Send + Sync + 'static) -> PluginConfirmHandler {
        Arc::new(move |_| {
            let action = ask();
            Box::pin(async move { ElicitResult::new(action) })
        })
    }

    fn question() -> ElicitRequestParams {
        ElicitRequestParams::FormElicitationParams {
            meta: None,
            message: "?".into(),
            requested_schema: ElicitationSchema::builder().build().unwrap(),
        }
    }

    #[tokio::test]
    async fn one_program_at_a_time_works_in_the_folder_but_not_while_it_asks() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a_plugin");
        let lock = dir.path().join("a_plugin.lock");
        let is_free = {
            let lock = lock.clone();
            move || File::create(&lock).unwrap().try_lock().is_ok()
        };
        let folder = Arc::<Folder>::default();
        let turn = FolderTurn::take(&folder, &path).await.unwrap();
        assert!(!is_free());

        let seen = is_free.clone();
        let ask = asking(move || match seen() {
            true => ElicitationAction::Accept,
            false => ElicitationAction::Decline,
        });
        let answer = turn.free_while_asking(ask)(question()).await;
        assert_eq!(answer.action, ElicitationAction::Accept);
        assert!(!is_free(), "not taken back");
        drop(turn);
        assert!(is_free());
    }

    /// Or the answer would wait for the second call, which waits for the plugin, which waits for
    /// the answer.
    #[tokio::test]
    async fn a_second_call_to_the_same_program_does_not_hold_up_the_answer() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("a_plugin");
        let folder = Arc::<Folder>::default();
        let first = FolderTurn::take(&folder, &path).await.unwrap();
        let second = Arc::new(Mutex::new(None));
        let (keep, at, same) = (second.clone(), path.clone(), folder.clone());
        let ask: PluginConfirmHandler = Arc::new(move |_| {
            let (keep, at, same) = (keep.clone(), at.clone(), same.clone());
            Box::pin(async move {
                let second = FolderTurn::take(&same, &at).await.unwrap();
                *keep.lock().unwrap() = Some(second);
                ElicitResult::new(ElicitationAction::Accept)
            })
        });
        let answer = first.free_while_asking(ask);
        let answer = tokio::time::timeout(Duration::from_secs(5), answer(question()));
        assert_eq!(
            answer.await.expect("held up").action,
            ElicitationAction::Accept
        );
        // The other program still waits, for both.
        drop(first);
        let other = Arc::<Folder>::default();
        let wait =
            tokio::time::timeout(Duration::from_millis(100), FolderTurn::take(&other, &path));
        assert!(wait.await.is_err());
        second.lock().unwrap().take();
        FolderTurn::take(&other, &path).await.unwrap();
    }
}
