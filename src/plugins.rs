//! Finds the installed filter plugins, so a missing one costs its own stage
//! instead of the whole chain.

use crate::chain::LV2;
use std::collections::HashSet;
use std::ffi::CString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::{env, fs};

const RNNOISE: &str = "librnnoise_ladspa.so";
/// The name distros use, and how the download on GitHub is called.
const DEEP_FILTER: &str = "libdeep_filter_ladspa";

pub struct Plugins {
    /// The stages after noise reduction.
    pub lv2: [bool; 6],
    /// Whether PipeWire itself can run LV2 plugins.
    pub lv2_host: bool,
    pub rnnoise: Option<PathBuf>,
    pub deep_filter: Option<PathBuf>,
}

impl Plugins {
    pub fn noise(&self, deep_filter: bool) -> Option<&Path> {
        if deep_filter {
            self.deep_filter.as_deref()
        } else {
            self.rnnoise.as_deref()
        }
    }

    pub fn stages(&self, deep_filter: bool) -> [bool; 7] {
        let mut stages = [self.noise(deep_filter).is_some(); 7];
        stages[1..].copy_from_slice(&self.lv2);
        stages
    }
}

fn system_libs() -> [PathBuf; 4] {
    let multiarch = format!("/usr/lib/{}-linux-gnu", env::consts::ARCH);
    ["/usr/local/lib", "/usr/lib64", "/usr/lib", &multiarch].map(PathBuf::from)
}

/// LV2 support is its own file since PipeWire 1.4, which some distros package
/// separately. Before, it was compiled into the module, or left out as in
/// Ubuntu 24.04. A PipeWire in an unusual place gets the benefit of the doubt.
fn can_host_lv2(libs: &[PathBuf]) -> bool {
    let graph = |lib: &PathBuf, file: &str| lib.join("spa-0.2/filter-graph").join(file);
    if libs
        .iter()
        .any(|lib| graph(lib, "libspa-filter-graph.so").exists())
    {
        let plugin = "libspa-filter-graph-plugin-lv2.so";
        return libs.iter().any(|lib| graph(lib, plugin).exists());
    }
    libs.iter()
        .find_map(|lib| fs::read(lib.join("pipewire-0.3/libpipewire-module-filter-chain.so")).ok())
        .is_none_or(|module| module.windows(4).any(|w| w == b"lilv"))
}

/// `$var` when set, otherwise the per-user folder and the usual system ones.
fn search_path(var: &str, kind: &str) -> Vec<PathBuf> {
    if let Some(path) = env::var_os(var).filter(|p| !p.is_empty()) {
        return env::split_paths(&path).collect();
    }
    let home = env::var_os("HOME").map(|h| Path::new(&h).join(format!(".{kind}")));
    let system = system_libs().map(|lib| lib.join(kind));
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
    // Releases ship RNNoise in lib/cardioid beside bin. A system copy wins.
    let bundled = env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.parent()?.join("lib/cardioid")));
    let mut ladspa = search_path("LADSPA_PATH", "ladspa");
    ladspa.extend(bundled);
    let lv2_host = can_host_lv2(&system_libs());
    Plugins {
        lv2_host,
        lv2: std::array::from_fn(|i| lv2_host && manifests.iter().any(|m| declares(m, LV2[i].uri))),
        rnnoise: find_library(&ladspa, |name| name == RNNOISE),
        deep_filter: find_library(&ladspa, |name| {
            name.starts_with(DEEP_FILTER) && name.ends_with(".so")
        }),
    }
}

fn find_library(dirs: &[PathBuf], matches: impl Fn(&str) -> bool) -> Option<PathBuf> {
    dirs.iter()
        .filter_map(|dir| fs::read_dir(dir).ok())
        .flat_map(|dir| dir.flatten())
        .filter(|file| file.file_name().to_str().is_some_and(&matches))
        .map(|file| file.path())
        .find(|path| loads(path))
}

/// One plugin that can't be loaded would stop the whole chain. That happens
/// with a download for another processor, or when a library it needs is missing.
fn loads(path: &Path) -> bool {
    let Ok(name) = CString::new(path.as_os_str().as_bytes()) else {
        return false;
    };
    // SAFETY: the same library is about to run in the filter process, and no
    // pointer into it outlives the handle.
    unsafe {
        let handle = libc::dlopen(name.as_ptr(), libc::RTLD_LAZY | libc::RTLD_LOCAL);
        !handle.is_null() && libc::dlclose(handle) == 0
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lv2_support_is_found_in_both_layouts() {
        let lib = env::temp_dir().join(format!("cardioid-host-{}", std::process::id()));
        let libs = [lib.clone()];
        let module = lib.join("pipewire-0.3/libpipewire-module-filter-chain.so");
        let graph = lib.join("spa-0.2/filter-graph");
        fs::create_dir_all(module.parent().unwrap()).unwrap();
        fs::create_dir_all(&graph).unwrap();
        assert!(can_host_lv2(&libs));
        fs::write(&module, "no such support").unwrap();
        assert!(!can_host_lv2(&libs));
        fs::write(&module, "uses lilv_world_new").unwrap();
        assert!(can_host_lv2(&libs));
        fs::write(graph.join("libspa-filter-graph.so"), "").unwrap();
        assert!(!can_host_lv2(&libs));
        fs::write(graph.join("libspa-filter-graph-plugin-lv2.so"), "").unwrap();
        assert!(can_host_lv2(&libs));
        fs::remove_dir_all(lib).unwrap();
    }

    #[test]
    fn a_library_that_cannot_load_is_passed_over() {
        let dir = env::temp_dir().join(format!("cardioid-plugins-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        fs::write(dir.join(RNNOISE), "not a library").unwrap();
        let found = find_library(std::slice::from_ref(&dir), |name| name == RNNOISE);
        fs::remove_dir_all(dir).unwrap();
        assert_eq!(found, None);
    }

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
