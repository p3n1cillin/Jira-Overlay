//! keygen, publish and verify against temporary folders only.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use jo_core::autoupdate::{MANIFEST, SIGNATURE, TrustedKeys, installer_name, read_signed};
use jo_release::{PRIVATE_FILE, PUBLIC_FILE, acl, keygen, load_private, load_public, prune, publish, verify};

const WHEN: &str = "2099-01-01T00:00:00Z";

fn installer(dir: &Path, version: &str, payload: &[u8]) -> PathBuf {
    let path = dir.join(installer_name(version));
    fs::create_dir_all(dir).unwrap();
    fs::write(&path, payload).unwrap();
    path
}

#[test]
fn keygen_restricts_the_private_key_and_never_overwrites() {
    let dir = tempfile::tempdir().unwrap();
    let out = dir.path().join("keys");
    let files = keygen(&out).unwrap();
    assert_eq!(files.private, out.join(PRIVATE_FILE));
    let expected = acl::canonical_sddl(&acl::owner_only_sddl().unwrap()).unwrap();
    assert_eq!(acl::dacl(&files.private).unwrap(), expected, "current user only, protected");
    let key = load_private(&files.private).unwrap();
    let public = load_public(&files.public).unwrap();
    assert_eq!(public.keys(), [key.verifying_key()]);
    assert_eq!(files.fingerprint, jo_release::fingerprint(&key));

    let before = fs::read(&files.private).unwrap();
    assert!(keygen(&out).unwrap_err().contains("refusing to overwrite"));
    assert_eq!(fs::read(&files.private).unwrap(), before);
    fs::remove_file(&files.private).unwrap();
    assert!(keygen(&out).is_err(), "an existing public key alone also blocks keygen");

    let text = fs::read_to_string(out.join(PUBLIC_FILE)).unwrap();
    assert!(TrustedKeys::parse(&text).is_ok());
    assert!(TrustedKeys::parse(&String::from_utf8(before).unwrap()).is_err(), "a private key never passes as public");
    let other = keygen(&dir.path().join("other")).unwrap();
    assert_ne!(load_private(&other.private).unwrap().to_bytes(), key.to_bytes());
    assert!(load_private(&files.public).is_err());
}

#[test]
fn publish_writes_a_verifiable_signed_pair() {
    let dir = tempfile::tempdir().unwrap();
    let files = keygen(&dir.path().join("keys")).unwrap();
    let key = load_private(&files.private).unwrap();
    let (build, share) = (dir.path().join("build"), dir.path().join("share"));
    fs::create_dir_all(&build).unwrap();
    fs::create_dir_all(&share).unwrap();

    let first = installer(&build, "2099.01.01", b"setup one");
    let manifest = publish(&first, &key, &share, WHEN).unwrap();
    assert_eq!(manifest.installer, "JiraOverlay-2099.01.01-Setup.exe");
    assert_eq!(fs::read(share.join(&manifest.installer)).unwrap(), b"setup one");
    let signed = read_signed(&share, &load_public(&files.public).unwrap()).unwrap();
    assert_eq!(signed.manifest, manifest, "the app's own reader accepts it");
    assert_eq!(verify(&share, &files.public).unwrap(), manifest);
    assert_eq!(publish(&first, &key, &share, WHEN).unwrap(), manifest, "re-publishing is idempotent");
    let leftovers: Vec<_> = fs::read_dir(&share)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".tmp"))
        .collect();
    assert!(leftovers.is_empty(), "{leftovers:?}");

    let second = installer(&build, "2099.02.01", b"setup two");
    publish(&second, &key, &share, WHEN).unwrap();
    assert!(share.join(installer_name("2099.01.01")).exists(), "older installers are kept");
    assert_eq!(verify(&share, &files.public).unwrap().version, "2099.02.01");

    let older = publish(&first, &key, &share, WHEN).unwrap_err();
    assert!(older.contains("refusing to publish the older"), "{older}");
    let rebuilt = installer(&dir.path().join("rebuilt"), "2099.02.01", b"different");
    let changed = publish(&rebuilt, &key, &share, WHEN).unwrap_err();
    assert!(changed.contains("different bytes"), "{changed}");
    fs::write(build.join("setup.exe"), b"x").unwrap();
    assert!(publish(&build.join("setup.exe"), &key, &share, WHEN).is_err(), "unexpected installer name");
    assert!(publish(&second, &key, &share.join("missing"), WHEN).is_err(), "the share folder must exist");
}

#[test]
fn verify_rejects_tampering_and_untrusted_signatures() {
    let dir = tempfile::tempdir().unwrap();
    let files = keygen(&dir.path().join("keys")).unwrap();
    let key = load_private(&files.private).unwrap();
    let share = dir.path().join("share");
    fs::create_dir_all(&share).unwrap();
    let setup = installer(dir.path(), "2099.01.01", b"setup one");
    publish(&setup, &key, &share, WHEN).unwrap();

    let stranger = keygen(&dir.path().join("stranger")).unwrap();
    assert!(verify(&share, &stranger.public).unwrap_err().contains("JIRA-U303"), "another key");

    let published = share.join(installer_name("2099.01.01"));
    fs::write(&published, b"setup 0ne").unwrap();
    assert!(verify(&share, &files.public).unwrap_err().contains("JIRA-U311"), "tampered installer");
    fs::write(&published, b"setup one").unwrap();

    let manifest = fs::read(share.join(MANIFEST)).unwrap();
    let tampered = String::from_utf8(manifest.clone()).unwrap().replace("\"size\": 9", "\"size\": 10");
    fs::write(share.join(MANIFEST), tampered).unwrap();
    assert!(verify(&share, &files.public).unwrap_err().contains("JIRA-U303"), "tampered manifest");
    fs::write(share.join(MANIFEST), manifest).unwrap();
    fs::remove_file(share.join(SIGNATURE)).unwrap();
    assert!(verify(&share, &files.public).unwrap_err().contains("JIRA-U303"), "unsigned");
}

#[test]
fn command_line_round_trip() {
    let dir = tempfile::tempdir().unwrap();
    let exe = env!("CARGO_BIN_EXE_jo-release");
    let run = |args: &[&Path]| Command::new(exe).args(args).output().unwrap();
    let keys = dir.path().join("keys");
    let share = dir.path().join("share");
    fs::create_dir_all(&share).unwrap();
    let setup = installer(dir.path(), "2099.01.01", b"setup one");
    let p = |s: &str| PathBuf::from(s);

    assert!(run(&[&p("keygen"), &p("--out"), &keys]).status.success());
    let published =
        run(&[&p("publish"), &p("--installer"), &setup, &p("--key"), &keys.join(PRIVATE_FILE), &p("--to"), &share]);
    assert!(published.status.success(), "{}", String::from_utf8_lossy(&published.stderr));
    let verified = run(&[&p("verify"), &p("--from"), &share, &p("--pub"), &keys.join(PUBLIC_FILE)]);
    assert!(String::from_utf8_lossy(&verified.stdout).starts_with("OK: JiraOverlay-2099.01.01-Setup.exe"));
    assert_eq!(run(&[&p("keygen"), &p("--out"), &keys]).status.code(), Some(1), "refuses to overwrite");
    assert_eq!(run(&[&p("frobnicate")]).status.code(), Some(2));
    assert_eq!(run(&[&p("verify"), &p("--from")]).status.code(), Some(1));
}

#[test]
fn prune_keeps_the_newest_installers_and_touches_nothing_else() {
    let dir = tempfile::tempdir().unwrap();
    let files = keygen(&dir.path().join("keys")).unwrap();
    let key = load_private(&files.private).unwrap();
    let trusted = load_public(&files.public).unwrap();
    let (build, share) = (dir.path().join("build"), dir.path().join("share"));
    fs::create_dir_all(&share).unwrap();
    let names = |share: &Path| {
        let mut n: Vec<String> =
            fs::read_dir(share).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().into_owned()).collect();
        n.sort();
        n
    };

    // Nothing published yet: nothing is removed, whatever is there.
    fs::write(share.join(installer_name("2001.01.01")), b"stray").unwrap();
    assert!(prune(&share, &trusted, 1).unwrap_err().starts_with("Nothing was pruned"));
    assert!(share.join(installer_name("2001.01.01")).exists());

    let versions = ["2099.01.01", "2099.01.02", "2099.02.01", "2099.02.01.1", "2099.03.01"];
    for (i, v) in versions.iter().enumerate() {
        publish(&installer(&build, v, format!("setup {i}").as_bytes()), &key, &share, WHEN).unwrap();
    }
    // Other people's files, a team folder and lookalike names stay.
    fs::create_dir(share.join("Shared")).unwrap();
    fs::write(share.join("Shared").join(installer_name("2000.01.01")), b"inside a folder").unwrap();
    fs::write(share.join("notes.txt"), b"keep me").unwrap();
    fs::write(share.join("JiraOverlay-2000.01.01-Setup.exe.bak"), b"not an installer name").unwrap();

    let removed = prune(&share, &trusted, 3).unwrap();
    assert_eq!(removed, [installer_name("2001.01.01"), installer_name("2099.01.01"), installer_name("2099.01.02")]);
    assert_eq!(
        names(&share),
        [
            "JiraOverlay-2000.01.01-Setup.exe.bak".to_owned(),
            installer_name("2099.02.01"),
            installer_name("2099.02.01.1"),
            installer_name("2099.03.01"),
            "Shared".into(),
            MANIFEST.into(),
            SIGNATURE.into(),
            "notes.txt".into(),
        ]
        .into_iter()
        .collect::<std::collections::BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>()
    );
    assert!(share.join("Shared").join(installer_name("2000.01.01")).exists(), "never looks inside folders");
    assert_eq!(verify(&share, &files.public).unwrap().version, "2099.03.01", "the release still verifies");
    assert!(prune(&share, &trusted, 3).unwrap().is_empty(), "pruning again removes nothing");

    // keep 1: only the published installer; an untrusted key prunes nothing.
    let stranger = load_public(&keygen(&dir.path().join("stranger")).unwrap().public).unwrap();
    assert!(prune(&share, &stranger, 1).is_err());
    assert!(share.join(installer_name("2099.02.01")).exists());
    assert_eq!(prune(&share, &trusted, 1).unwrap(), [installer_name("2099.02.01"), installer_name("2099.02.01.1")]);
    assert!(share.join(installer_name("2099.03.01")).exists());
    assert_eq!(prune(&share, &trusted, 0).unwrap(), Vec::<String>::new(), "0 means the same as 1");
}

#[test]
fn publishing_prunes_by_default_from_the_command_line() {
    let dir = tempfile::tempdir().unwrap();
    let exe = env!("CARGO_BIN_EXE_jo-release");
    let run = |args: &[&Path]| Command::new(exe).args(args).output().unwrap();
    let p = |s: &str| PathBuf::from(s);
    let (keys, share) = (dir.path().join("keys"), dir.path().join("share"));
    fs::create_dir_all(&share).unwrap();
    assert!(run(&[&p("keygen"), &p("--out"), &keys]).status.success());
    for (i, v) in ["2099.01.01", "2099.01.02", "2099.01.03", "2099.01.04"].iter().enumerate() {
        let setup = installer(&dir.path().join(format!("b{i}")), v, format!("setup {i}").as_bytes());
        let out =
            run(&[&p("publish"), &p("--installer"), &setup, &p("--key"), &keys.join(PRIVATE_FILE), &p("--to"), &share]);
        assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));
    }
    assert!(!share.join(installer_name("2099.01.01")).exists(), "the default keeps 3");
    assert!(share.join(installer_name("2099.01.02")).exists());
    let pruned = run(&[&p("prune"), &p("--from"), &share, &p("--pub"), &keys.join(PUBLIC_FILE), &p("--keep"), &p("2")]);
    assert!(String::from_utf8_lossy(&pruned.stdout).contains(&installer_name("2099.01.02")));
    assert!(share.join(installer_name("2099.01.03")).exists() && share.join(installer_name("2099.01.04")).exists());
    let bad = run(&[&p("prune"), &p("--from"), &share, &p("--pub"), &keys.join(PUBLIC_FILE), &p("--keep"), &p("none")]);
    assert_eq!(bad.status.code(), Some(1));
}
