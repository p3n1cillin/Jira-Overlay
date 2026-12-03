//! `jo-release`: sign and publish Jira Overlay installers for share updates.
//!
//! ```text
//! jo-release keygen  [--out <dir>]
//! jo-release publish --installer <JiraOverlay-<v>-Setup.exe> --key <update-signing.key> --to <share folder>
//! jo-release verify  --from <share folder> --pub <update-signing.pub>
//! jo-release prune   --from <share folder> --pub <update-signing.pub> [--keep N]
//! ```

use std::collections::HashMap;
use std::path::PathBuf;
use std::process::ExitCode;

const USAGE: &str = "usage:
  jo-release keygen  [--out <dir>]            (default %USERPROFILE%\\.jira-overlay-signing)
  jo-release publish --installer <JiraOverlay-<version>-Setup.exe> --key <update-signing.key> --to <share folder> [--keep N]
  jo-release verify  --from <share folder> --pub <update-signing.pub>
  jo-release prune   --from <share folder> --pub <update-signing.pub> [--keep N]

publish and prune keep the newest N installers on the share (default 3, the published one included).";

fn options(args: &[String], allowed: &[&str]) -> Result<HashMap<String, PathBuf>, String> {
    let mut found = HashMap::new();
    let mut iter = args.iter();
    while let Some(flag) = iter.next() {
        let name =
            flag.strip_prefix("--").filter(|n| allowed.contains(n)).ok_or_else(|| format!("Unknown option {flag}"))?;
        let value = iter.next().ok_or_else(|| format!("{flag} needs a value"))?;
        if found.insert(name.to_owned(), PathBuf::from(value)).is_some() {
            return Err(format!("{flag} given twice"));
        }
    }
    Ok(found)
}

fn required(options: &HashMap<String, PathBuf>, name: &str) -> Result<PathBuf, String> {
    options.get(name).cloned().ok_or_else(|| format!("--{name} is required"))
}

fn run(args: &[String]) -> Result<(), String> {
    let (command, rest) = args.split_first().ok_or("")?;
    match command.as_str() {
        "keygen" => {
            let opts = options(rest, &["out"])?;
            let out = match opts.get("out") {
                Some(dir) => dir.clone(),
                None => jo_release::default_key_dir().ok_or("USERPROFILE is not set; pass --out")?,
            };
            let files = jo_release::keygen(&out)?;
            println!("Private key: {} (DACL: current user only)", files.private.display());
            println!("Public key:  {}", files.public.display());
            println!("Fingerprint: {}", files.fingerprint);
            println!("Back up the private key offline now (e.g. KeePass); it cannot be recovered.");
            println!("Build installers with: build_installer_rust.py --update-key \"{}\"", files.public.display());
            Ok(())
        }
        "publish" => {
            let opts = options(rest, &["installer", "key", "to", "keep"])?;
            let keep = keep_count(&opts)?;
            let key = jo_release::load_private(&required(&opts, "key")?)?;
            let to = required(&opts, "to")?;
            let manifest = jo_release::publish(&required(&opts, "installer")?, &key, &to, &jo_release::now_rfc3339())?;
            println!(
                "Published {} ({} bytes, sha256 {}), signed by key {}; verified by reading it back.",
                manifest.installer,
                manifest.size,
                manifest.sha256,
                jo_release::fingerprint(&key)
            );
            let keys =
                jo_core::autoupdate::TrustedKeys::parse(&jo_release::public_line(&key)).map_err(|e| e.to_string())?;
            report_pruned(&jo_release::prune(&to, &keys, keep)?, keep);
            Ok(())
        }
        "prune" => {
            let opts = options(rest, &["from", "pub", "keep"])?;
            let keep = keep_count(&opts)?;
            let keys = jo_release::load_public(&required(&opts, "pub")?)?;
            report_pruned(&jo_release::prune(&required(&opts, "from")?, &keys, keep)?, keep);
            Ok(())
        }
        "verify" => {
            let opts = options(rest, &["from", "pub"])?;
            let manifest = jo_release::verify(&required(&opts, "from")?, &required(&opts, "pub")?)?;
            println!(
                "OK: {} {} ({} bytes, published {}) is signed by a trusted key and matches its SHA-256.",
                manifest.installer, manifest.version, manifest.size, manifest.published
            );
            Ok(())
        }
        _ => Err(String::new()),
    }
}

/// `--keep N` (installers left on the share, the published one included).
fn keep_count(options: &HashMap<String, PathBuf>) -> Result<usize, String> {
    match options.get("keep") {
        None => Ok(jo_release::KEEP_INSTALLERS),
        Some(value) => value
            .to_str()
            .and_then(|v| v.parse::<usize>().ok())
            .filter(|n| *n >= 1)
            .ok_or_else(|| "--keep must be a whole number of at least 1".into()),
    }
}

fn report_pruned(removed: &[String], keep: usize) {
    if removed.is_empty() {
        println!("No older installers to remove (keeping the newest {keep}).");
    } else {
        println!("Removed {} older installer(s), keeping the newest {keep}: {}", removed.len(), removed.join(", "));
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    match run(&args) {
        Ok(()) => ExitCode::SUCCESS,
        Err(text) if text.is_empty() => {
            eprintln!("{USAGE}");
            ExitCode::from(2)
        }
        Err(text) => {
            eprintln!("error: {text}");
            ExitCode::from(1)
        }
    }
}
