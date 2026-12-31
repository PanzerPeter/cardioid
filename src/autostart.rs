//! The login entry in `~/.config/autostart`.

use crate::chain::config_home;
use std::path::PathBuf;
use std::{env, fs, io};

fn entry_path() -> PathBuf {
    config_home().join("autostart/cardioid.desktop")
}

pub fn enabled() -> bool {
    entry_path().exists()
}

/// Quoting rules of the Desktop Entry spec, applied after its string escapes.
fn quoted(path: &str) -> String {
    let mut out = String::from("\"");
    for c in path.chars() {
        match c {
            '"' | '`' | '$' => out.extend(["\\\\", &c.to_string()]),
            '\\' => out.push_str("\\\\\\\\"),
            '%' => out.push_str("%%"),
            c => out.push(c),
        }
    }
    out + "\""
}

pub fn set(on: bool) -> io::Result<()> {
    let path = entry_path();
    if !on {
        return fs::remove_file(path);
    }
    let exe = env::current_exe()?;
    fs::create_dir_all(path.parent().expect("entry has a parent"))?;
    fs::write(
        path,
        format!(
            "[Desktop Entry]\nType=Application\nName=Cardioid\nExec={} --background\nIcon=cardioid\n",
            quoted(&exe.to_string_lossy())
        ),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exec_paths_are_quoted() {
        assert_eq!(quoted("/opt/my apps/c"), "\"/opt/my apps/c\"");
        assert_eq!(quoted("/a$b%c"), r#""/a\\$b%%c""#);
    }
}
