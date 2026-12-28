//! The plugins one host session has loaded. The built-in ones are fixed; the user's follow
//! `state.json`, so switching one off, removing or updating it takes effect while a project is
//! open.

use crate::plugins::{LoadedPlugin, load_plugins};
use crate::user_plugins::{PluginProblem, load_user_plugins, read_state, state_record};
use anyhow::Result;
use nexteda_plugin_sdk::endorsement::VerifiedEndorsement;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

pub(crate) struct Loaded {
    pub plugins: Vec<LoadedPlugin>,
    /// Ids of the plugins above that live in `<data_dir>/plugins/store/` (`state.json`).
    pub user_ids: BTreeSet<String>,
    /// Verified cryptographic endorsement per installed plugin id (#579).
    pub endorsements: BTreeMap<String, VerifiedEndorsement>,
    /// Installed plugins that did not load, and how to fix each.
    pub problems: Vec<PluginProblem>,
    /// The record the above was read from.
    record: Option<Vec<u8>>,
}

#[derive(Clone)]
pub(crate) struct PluginSet {
    builtins: Arc<Vec<LoadedPlugin>>,
    data_dir: PathBuf,
    now: Arc<Mutex<Arc<Loaded>>>,
}

impl PluginSet {
    /// A broken built-in plugin is a broken install and fails; a broken one in `store/` only
    /// stops itself.
    pub fn open(plugins_dir: Option<&Path>, data_dir: &Path) -> Result<Self> {
        let builtins = plugins_dir.map_or(Ok(Vec::new()), load_plugins)?;
        let loaded = Self::load(&builtins, data_dir, state_record(data_dir));
        Ok(Self {
            builtins: Arc::new(builtins),
            data_dir: data_dir.to_path_buf(),
            now: Arc::new(Mutex::new(Arc::new(loaded))),
        })
    }

    fn load(builtins: &[LoadedPlugin], data_dir: &Path, record: Option<Vec<u8>>) -> Loaded {
        let (user, problems) = load_user_plugins(data_dir, builtins);
        for problem in &problems {
            eprintln!("nexteda-host warning: plugin not loaded: {problem}");
        }
        let user_ids = user.iter().map(|p| p.manifest.id.clone()).collect();
        let endorsements = read_state(&data_dir.join("plugins"))
            .map(|state| {
                state
                    .plugins
                    .into_iter()
                    .filter_map(|(id, rec)| rec.endorsement.map(|e| (id, e)))
                    .collect()
            })
            .unwrap_or_default();
        let mut plugins = builtins.to_vec();
        plugins.extend(user);
        Loaded {
            plugins,
            user_ids,
            endorsements,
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
        let mut now = self.lock();
        let record = state_record(&self.data_dir);
        if record == now.record {
            return;
        }
        let next = Self::load(&self.builtins, &self.data_dir, record);
        apply(&next);
        *now = Arc::new(next);
    }
}
