//! Adversarial regression corpus for the host capability layer.

use anagama_host::{CapTable, Host, RealHost, SimHost};

fn sandbox_caps() -> CapTable {
    CapTable {
        read_prefixes: vec!["/sandbox/".into()],
    }
}

#[test]
fn cap_table_normalizes_traversal_and_boundaries() {
    let caps = sandbox_caps();
    assert!(caps.allows("/sandbox/a.txt"));
    assert!(caps.allows("/sandbox/sub/../a.txt"));
    assert!(!caps.allows("/sandbox/../etc/passwd"));
    assert!(!caps.allows("/sandbox/../../etc/passwd"));
    assert!(!caps.allows("/sandbox2/a.txt"));
    assert!(!caps.allows("/database/a.txt"));
    assert!(!caps.allows("sandbox/a.txt"));

    let all = CapTable::allow_all();
    assert!(all.allows("/etc/passwd"));
    assert!(!all.allows("../etc/passwd"));
    assert!(!all.allows("relative.txt"));
    assert!(!CapTable::none().allows("/sandbox/a.txt"));
}

#[test]
fn sim_host_denies_traversal_and_symlink_escape() {
    let mut host = SimHost::new(7)
        .with_file("/sandbox/ok.txt", "ok")
        .with_file("/outside/secret.txt", "secret")
        .with_link("/sandbox/escape", "/outside/secret.txt");
    host.caps = sandbox_caps();

    assert_eq!(host.read_file("/sandbox/ok.txt").unwrap(), "ok");
    for path in [
        "/sandbox/../outside/secret.txt",
        "/sandbox/../../etc/passwd",
        "/sandbox/escape",
    ] {
        let err = host.read_file(path).unwrap_err();
        assert!(
            err.contains("capability denied"),
            "expected denial for {path}, got {err}"
        );
    }
    assert!(host.stat("/sandbox/escape").is_err());
    assert!(host.lstat("/outside/secret.txt").is_err());
    assert!(host.read_dir("/sandbox/../outside").is_err());
}

#[test]
fn real_host_denies_lexical_traversal_before_fs_access() {
    let mut host = RealHost::new(CapTable {
        read_prefixes: vec!["/definitely-not-allowed-prefix/".into()],
    });
    let err = host.stat("/definitely-not-allowed-prefix/../etc/passwd");
    assert!(
        err.unwrap_err().contains("capability denied"),
        "traversal must be denied before touching the filesystem"
    );
}
