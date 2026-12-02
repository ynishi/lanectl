//! Declares the platforms lanectl supports, once.
//!
//! `PLATFORMS` is the only place the set of platforms, and the `target_os` each
//! one answers to, is written. Everything else is made from it:
//!
//! ```text
//!   PLATFORMS ──> cfg `lanectl_platform` (present when the target is in the table)
//!                 cfg `lanectl_platform = "<name>"` (the one platform of the target)
//!             ──> OUT_DIR/platform.rs: Platform, Platform::ALL, Platform::name,
//!                 Platform::from_name, CURRENT
//! ```
//!
//! The target is read from `CARGO_CFG_TARGET_OS`, which is the platform the
//! crate is built for; `cfg!(target_os = ..)` in a build script would be the
//! platform of the machine that builds. A target that is not in the table is
//! not an error: it has no `lanectl_platform` cfg, and `CURRENT` is
//! `Target::Unsupported`.

use std::env;
use std::error::Error;
use std::fmt::Write as _;
use std::fs;
use std::path::PathBuf;

/// `(target_os, name, variant)` for every supported platform, in the order of
/// `Platform::ALL`.
const PLATFORMS: [(&str, &str, &str); 2] =
    [("macos", "macos", "Macos"), ("linux", "linux", "Linux")];

fn main() -> Result<(), Box<dyn Error>> {
    println!("cargo::rerun-if-changed=build.rs");

    let mut values = String::from("none()");
    for (_, name, _) in PLATFORMS {
        write!(values, ", \"{name}\"")?;
    }
    println!("cargo::rustc-check-cfg=cfg(lanectl_platform, values({values}))");

    let target_os = env::var("CARGO_CFG_TARGET_OS")?;
    let current = PLATFORMS.iter().find(|(os, _, _)| *os == target_os);
    if let Some((_, name, _)) = current {
        println!("cargo::rustc-cfg=lanectl_platform");
        println!("cargo::rustc-cfg=lanectl_platform=\"{name}\"");
    }

    let out = PathBuf::from(env::var("OUT_DIR")?).join("platform.rs");
    fs::write(out, generated(current.map(|(_, _, variant)| *variant))?)?;
    Ok(())
}

/// The text of `platform.rs`; `current` is the variant of the target, if it is
/// in the table.
fn generated(current: Option<&str>) -> Result<String, Box<dyn Error>> {
    let mut text = String::new();
    text.push_str(
        "/// A platform lanectl supports.\n\
         ///\n\
         /// Made from the table in `build.rs`, the one place the set is written.\n\
         #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]\n\
         pub enum Platform {\n",
    );
    for (os, _, variant) in PLATFORMS {
        writeln!(text, "    /// The platform of `target_os = \"{os}\"`.")?;
        writeln!(text, "    {variant},")?;
    }
    text.push_str("}\n\nimpl Platform {\n");

    let all: Vec<String> = PLATFORMS
        .iter()
        .map(|(_, _, variant)| format!("Platform::{variant}"))
        .collect();
    text.push_str("    /// Every platform, in the order of the table in `build.rs`.\n");
    writeln!(
        text,
        "    pub const ALL: [Platform; {}] = [{}];\n",
        PLATFORMS.len(),
        all.join(", ")
    )?;

    text.push_str(
        "    /// The name of the platform: the text of its `lanectl_platform` cfg.\n\
         \x20   pub const fn name(self) -> &'static str {\n\
         \x20       match self {\n",
    );
    for (_, name, variant) in PLATFORMS {
        writeln!(text, "            Platform::{variant} => \"{name}\",")?;
    }
    text.push_str("        }\n    }\n\n");

    text.push_str(
        "    /// The platform called `name`, or `None` when there is none.\n\
         \x20   pub fn from_name(name: &str) -> Option<Platform> {\n\
         \x20       match name {\n",
    );
    for (_, name, variant) in PLATFORMS {
        writeln!(text, "            \"{name}\" => Some(Platform::{variant}),")?;
    }
    text.push_str("            _ => None,\n        }\n    }\n}\n\n");

    text.push_str("/// The target this build is for.\n");
    match current {
        Some(variant) => writeln!(
            text,
            "pub const CURRENT: Target = Target::Supported(Platform::{variant});"
        )?,
        None => writeln!(text, "pub const CURRENT: Target = Target::Unsupported;")?,
    }
    Ok(text)
}
