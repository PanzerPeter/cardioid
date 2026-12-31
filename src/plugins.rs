//! Finds the installed filter plugins, so a missing one costs its own stage
//! instead of the whole chain.

use crate::chain::{NODES, Plugin};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::{env, fs};

const RNNOISE: &str = "librnnoise_ladspa.so";

pub struct Plugins {
    pub stages: [bool; 7],
    pub rnnoise: PathBuf,
}

/// `$var` when set, otherwise the per-user folder and the usual system ones.
fn search_path(var: &str, kind: &str) -> Vec<PathBuf> {
    if let Some(path) = env::var_os(var).filter(|p| !p.is_empty()) {
        return env::split_paths(&path).collect();
    }
    let home = env::var_os("HOME").map(|h| Path::new(&h).join(format!(".{kind}")));
    let multiarch = format!("/usr/lib/{}-linux-gnu", env::consts::ARCH);
    let system = ["/usr/local/lib", "/usr/lib64", "/usr/lib", &multiarch]
        .map(|lib| Path::new(lib).join(kind));
    let mut dirs: Vec<PathBuf> = home
        .into_iter()
        .chain(system)
        .filter_map(|dir| dir.canonicalize().ok())
        .collect();
    // lib64 is often a link to lib. Listed twice, every plugin loads twice.
    let mut seen = HashSet::new();
    dirs.retain(|dir| seen.insert(dir.clone()));
    dirs
}

/// The folders searched here, for the filter process to use the same ones.
pub fn lv2_path() -> std::ffi::OsString {
    env::join_paths(search_path("LV2_PATH", "lv2")).unwrap_or_default()
}

/// Manifests name a plugin by its full URI or through a prefix for its base.
fn declares(manifest: &str, uri: &str) -> bool {
    let (base, name) = uri.split_at(uri.rfind('/').map_or(0, |i| i + 1));
    let (full, prefix) = (format!("<{uri}>"), format!("<{base}>"));
    let short = format!(":{name}");
    let prefixed = manifest.contains(&prefix);
    manifest
        .split_whitespace()
        .any(|word| word == full || (prefixed && word.ends_with(&short)))
}

pub fn detect() -> Plugins {
    let manifests: Vec<String> = search_path("LV2_PATH", "lv2")
        .iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|dir| dir.flatten())
        .filter_map(|bundle| fs::read_to_string(bundle.path().join("manifest.ttl")).ok())
        .collect();
    let rnnoise = search_path("LADSPA_PATH", "ladspa")
        .into_iter()
        .map(|dir| dir.join(RNNOISE))
        .find(|file| file.is_file());
    Plugins {
        stages: std::array::from_fn(|stage| match NODES[stage].plugin {
            Plugin::Rnnoise => rnnoise.is_some(),
            Plugin::Lv2(uri) => manifests.iter().any(|m| declares(m, uri)),
        }),
        rnnoise: rnnoise.unwrap_or_default(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn manifests_match_whole_plugin_names_only() {
        let gate = "http://lsp-plug.in/plugins/lv2/gate_mono";
        let prefix = "@prefix plug: <http://lsp-plug.in/plugins/lv2/> .\n";
        assert!(declares(
            &format!("{prefix}plug:gate_mono\n a lv2:Plugin"),
            gate
        ));
        assert!(declares(&format!("<{gate}> a lv2:Plugin"), gate));
        assert!(!declares(&format!("{prefix}plug:mb_gate_mono\n"), gate));
        assert!(!declares("@prefix x: <http://other/> .\nx:gate_mono", gate));
    }
}
