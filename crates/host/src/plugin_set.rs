//! The plugins one host session has loaded. Those from a folder are fixed; the installed ones follow
//! `state.json`, so switching one off, removing or updating it takes effect while a project is
//! open.

use crate::plugins::LoadedPlugin;
use crate::trust::PINNED_ROOTS;
use crate::user_plugins::{PluginProblem, load_folder, load_installed, state_record};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) struct Loaded {
    pub plugins: Vec<LoadedPlugin>,
    /// Plugins that did not load, and how to fix each.
    pub problems: Vec<PluginProblem>,
    /// The record the above was read from.
    record: [Option<Vec<u8>>; 2],
}

#[derive(Clone)]
pub(crate) struct PluginSet {
    folder: Arc<(Vec<LoadedPlugin>, Vec<PluginProblem>)>,
    data_dir: PathBuf,
    now: Arc<Mutex<Arc<Loaded>>>,
}

impl PluginSet {
    /// A broken plugin only stops itself.
    pub fn open(plugins_dir: Option<&Path>, data_dir: &Path) -> Self {
        let folder = plugins_dir.map(load_folder).unwrap_or_default();
        for problem in &folder.1 {
            eprintln!("nexteda-host warning: plugin not loaded: {problem}");
        }
        let loaded = Self::load(&folder, data_dir, state_record(data_dir));
        Self {
            folder: Arc::new(folder),
            data_dir: data_dir.to_path_buf(),
            now: Arc::new(Mutex::new(Arc::new(loaded))),
        }
    }

    fn load(
        folder: &(Vec<LoadedPlugin>, Vec<PluginProblem>),
        data_dir: &Path,
        record: [Option<Vec<u8>>; 2],
    ) -> Loaded {
        let (mut plugins, mut problems) = folder.clone();
        let (installed, broken) = load_installed(data_dir, &plugins, PINNED_ROOTS);
        for problem in &broken {
            eprintln!("nexteda-host warning: plugin not loaded: {problem}");
        }
        plugins.extend(installed);
        problems.extend(broken);
        Loaded {
            plugins,
            problems,
            record,
        }
    }

    pub fn get(&self) -> Arc<Loaded> {
        self.lock().clone()
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Arc<Loaded>> {
        self.now
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// Load again if `state.json` or who is trusted changed. `apply` runs before anyone else sees the new set.
    pub fn refresh(&self, apply: impl FnOnce(&Loaded)) {
        let mut now = self.lock();
        let record = state_record(&self.data_dir);
        if record == now.record {
            return;
        }
        let next = Self::load(&self.folder, &self.data_dir, record);
        apply(&next);
        *now = Arc::new(next);
    }
}
