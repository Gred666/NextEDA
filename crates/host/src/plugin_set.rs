//! The plugins one host session has loaded. The built-in ones are fixed; the user's follow
//! `state.json`, so switching one off, removing or updating it takes effect while a project is
//! open.

use crate::plugins::{LoadedPlugin, load_plugins};
use crate::user_plugins::{PluginProblem, load_user_plugins, state_record};
use anyhow::Result;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) struct Loaded {
    pub plugins: Vec<LoadedPlugin>,
    /// Ids of the plugins above that the user installed.
    pub user_ids: BTreeSet<String>,
    /// Installed plugins that did not load, and how to fix each.
    pub problems: Vec<PluginProblem>,
    /// The record the above was read from.
    record: Option<Vec<u8>>,
}

#[derive(Clone)]
pub(crate) struct PluginSet {
    builtins: Arc<Vec<LoadedPlugin>>,
    data_dir: Option<PathBuf>,
    now: Arc<Mutex<Arc<Loaded>>>,
}

impl PluginSet {
    /// A broken built-in plugin is a broken install and fails; a broken one the user added only
    /// stops itself.
    pub fn open(plugins_dir: Option<&Path>, data_dir: Option<&Path>) -> Result<Self> {
        let builtins = plugins_dir.map_or(Ok(Vec::new()), load_plugins)?;
        let loaded = Self::load(&builtins, data_dir, data_dir.and_then(state_record));
        Ok(Self {
            builtins: Arc::new(builtins),
            data_dir: data_dir.map(Path::to_path_buf),
            now: Arc::new(Mutex::new(Arc::new(loaded))),
        })
    }

    fn load(builtins: &[LoadedPlugin], data_dir: Option<&Path>, record: Option<Vec<u8>>) -> Loaded {
        let (user, problems) = match data_dir {
            Some(dir) => load_user_plugins(dir, builtins),
            None => Default::default(),
        };
        for problem in &problems {
            eprintln!("nexteda-host warning: plugin not loaded: {problem}");
        }
        let user_ids = user.iter().map(|p| p.manifest.id.clone()).collect();
        let mut plugins = builtins.to_vec();
        plugins.extend(user);
        Loaded {
            plugins,
            user_ids,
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

    /// Load again if `state.json` changed. `apply` runs before anyone else sees the new set.
    pub fn refresh(&self, apply: impl FnOnce(&Loaded)) {
        let Some(data_dir) = self.data_dir.as_deref() else {
            return;
        };
        let mut now = self.lock();
        let record = state_record(data_dir);
        if record == now.record {
            return;
        }
        let next = Self::load(&self.builtins, Some(data_dir), record);
        apply(&next);
        *now = Arc::new(next);
    }
}
