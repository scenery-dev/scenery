#![allow(clippy::unwrap_used)]
use super::*;
use crate::sync::sse_client::{OrgPolicySnapshot, RevocationRecord};
use camino::Utf8PathBuf;
use scenery_core::revocation;
use scenery_core::signed::testing::*;
use scenery_core::signed::{
    STATUS_ACTIVE, STATUS_CLEARED, STATUS_REVOKED, TYP_ORG_POLICY, TYP_REVOCATION,
};

const ORG: &str = "org-1";

fn paired() -> (tempfile::TempDir, AppState) {
    let d = tempfile::tempdir().unwrap();
    let st = AppState::bootstrap_in(Utf8PathBuf::from_path_buf(d.path().to_path_buf()).unwrap())
        .unwrap();
    st.set_sync_state(verifier::REGISTRY_ORIGIN_KEY, TEST_ISS)
        .unwrap();
    st.set_sync_state(verifier::ORG_ID_KEY, ORG).unwrap();
    trust::pin_key(&st, TEST_ISS, TEST_KID, &trusted(1, TEST_KID).pubkey).unwrap();
    (d, st)
}

fn policy_env(seq: u64, mode: &str, block: bool) -> Envelope {
    let p = serde_json::to_vec(&serde_json::json!({
        "managed_paths_mode": mode, "block_third_party_inference": block
    }))
    .unwrap();
    let st = statement_json(
        TYP_ORG_POLICY,
        TEST_ISS,
        ORG,
        "org_policy",
        seq,
        STATUS_ACTIVE,
        Some(&p),
    );
    envelope(1, TEST_KID, &st, Some(&p))
}

#[test]
fn signed_org_policy_applies_payload_not_unsigned_siblings() {
    let (_d, st) = paired();
    let env = policy_env(1, "quarantine", true);
    // Unsigned siblings lie; only the signed payload counts.
    assert!(apply_org_policy(
        &st,
        Some(&env),
        Some("audit"),
        Some(false)
    ));
    assert_eq!(
        st.get_sync_state("managed_paths_mode").unwrap().as_deref(),
        Some("quarantine")
    );
    assert!(st
        .block_third_party_inference
        .load(std::sync::atomic::Ordering::Relaxed));
}

#[test]
fn unsigned_tampered_and_replayed_org_policy_is_ignored() {
    let (_d, st) = paired();
    assert!(!apply_org_policy(&st, None, Some("quarantine"), Some(true)));
    assert_eq!(st.get_sync_state("managed_paths_mode").unwrap(), None);

    let mut env = policy_env(5, "quarantine", true);
    let mut bytes = base64_decode(&env.statement);
    bytes[12] ^= 1;
    env.statement = base64_encode(&bytes);
    assert!(!apply_org_policy(&st, Some(&env), None, None));

    assert!(apply_org_policy(
        &st,
        Some(&policy_env(5, "audit", false)),
        None,
        None
    ));
    // Older seq: replay.
    assert!(!apply_org_policy(
        &st,
        Some(&policy_env(4, "quarantine", true)),
        None,
        None
    ));
    assert_eq!(
        st.get_sync_state("managed_paths_mode").unwrap().as_deref(),
        Some("audit")
    );
}

fn base64_decode(s: &str) -> Vec<u8> {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    URL_SAFE_NO_PAD.decode(s).unwrap()
}
fn base64_encode(b: &[u8]) -> String {
    use base64::engine::general_purpose::URL_SAFE_NO_PAD;
    use base64::Engine;
    URL_SAFE_NO_PAD.encode(b)
}

fn rev_env(org: &str, key: &str, seq: u64, status: &str) -> Envelope {
    signed_envelope(
        TYP_REVOCATION,
        org,
        &format!("revocation:mcp_server:{key}:"),
        seq,
        status,
        None,
    )
}

fn rec(key: &str, signed: Option<Envelope>) -> RevocationRecord {
    RevocationRecord {
        artifact_type: "mcp_server".into(),
        artifact_key: key.into(),
        version: None,
        signed,
    }
}

#[test]
fn only_a_verified_cleared_statement_lifts_a_revocation() {
    let (_d, st) = paired();
    let good = rev_env("*", "srv-1", 2, STATUS_CLEARED);
    assert!(verified_clear(
        &st,
        "mcp_server",
        "srv-1",
        None,
        Some(&good)
    ));
    // Missing, wrong subject and `revoked` statements do not clear.
    assert!(!verified_clear(&st, "mcp_server", "srv-1", None, None));
    assert!(!verified_clear(
        &st,
        "mcp_server",
        "srv-2",
        None,
        Some(&good)
    ));
    let revoked = rev_env("*", "srv-1", 3, STATUS_REVOKED);
    assert!(!verified_clear(
        &st,
        "mcp_server",
        "srv-1",
        None,
        Some(&revoked)
    ));
    // Forged: signed by an unknown key.
    let st_bytes = statement_json(
        TYP_REVOCATION,
        TEST_ISS,
        "*",
        "revocation:mcp_server:srv-1:",
        9,
        STATUS_CLEARED,
        None,
    );
    let forged = envelope(7, TEST_KID, &st_bytes, None);
    assert!(!verified_clear(
        &st,
        "mcp_server",
        "srv-1",
        None,
        Some(&forged)
    ));
}

#[test]
fn snapshot_drop_without_cleared_keeps_the_gate() {
    let (_d, st) = paired();
    // Locally revoked.
    revocation::upsert_revocation(&st, "mcp_server", "srv-1", None).unwrap();
    revocation::upsert_revocation(&st, "mcp_server", "srv-2", None).unwrap();
    // The next snapshot lists only srv-2 (srv-1 "dropped") and carries a
    // forged clear for srv-2: neither lifts anything.
    let forged = rev_env("*", "srv-2", 1, STATUS_ACTIVE);
    let plan = plan_revocations(&st, &[rec("srv-2", Some(forged))]);
    assert_eq!(plan.active.len(), 1);
    assert!(plan.cleared.is_empty());
    revocation::merge_snapshot(&st, &plan.active, &plan.cleared).unwrap();
    assert!(revocation::is_revoked(&st, "mcp_server", "srv-1", None).unwrap());
    assert!(revocation::is_revoked(&st, "mcp_server", "srv-2", None).unwrap());

    // A snapshot entry with a valid cleared statement does lift it.
    let ok = rev_env("*", "srv-1", 5, STATUS_CLEARED);
    let plan = plan_revocations(&st, &[rec("srv-1", Some(ok))]);
    assert_eq!(plan.cleared.len(), 1);
    revocation::merge_snapshot(&st, &plan.active, &plan.cleared).unwrap();
    assert!(!revocation::is_revoked(&st, "mcp_server", "srv-1", None).unwrap());
    assert!(revocation::is_revoked(&st, "mcp_server", "srv-2", None).unwrap());
}

#[test]
fn org_policy_snapshot_helper_uses_the_envelope() {
    let (_d, st) = paired();
    let p = OrgPolicySnapshot {
        managed_paths_mode: Some("audit".into()),
        block_third_party_inference: Some(false),
        signed: Some(policy_env(1, "quarantine", false)),
    };
    assert!(apply_org_policy_snapshot(&st, &p));
    assert_eq!(
        st.get_sync_state("managed_paths_mode").unwrap().as_deref(),
        Some("quarantine")
    );
}

#[test]
fn first_verified_snapshot_pins_the_org_once() {
    let (_d, st) = paired();
    st.delete_sync_state(verifier::ORG_ID_KEY).unwrap();
    let env = policy_env(1, "audit", false);
    // Wrong org in the snapshot: statement org does not match, no pin.
    pin_org_from_snapshot(&st, Some("other-org"), &[(TYP_ORG_POLICY, &env)]);
    assert_eq!(verifier::device_org(&st), None);
    pin_org_from_snapshot(&st, Some(ORG), &[(TYP_ORG_POLICY, &env)]);
    assert_eq!(verifier::device_org(&st).as_deref(), Some(ORG));
    // Once pinned, a snapshot naming another org does not change it.
    pin_org_from_snapshot(&st, Some("other-org"), &[(TYP_ORG_POLICY, &env)]);
    assert_eq!(verifier::device_org(&st).as_deref(), Some(ORG));
}

#[derive(Clone, Default)]
struct LogBuf(std::sync::Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for LogBuf {
    fn write(&mut self, b: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(b);
        Ok(b.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl<'a> tracing_subscriber::fmt::MakeWriter<'a> for LogBuf {
    type Writer = LogBuf;
    fn make_writer(&'a self) -> LogBuf {
        self.clone()
    }
}

/// Run `f` with WARN-and-up logging captured; returns what was logged.
fn warnings_during<F: FnOnce()>(f: F) -> String {
    let buf = LogBuf::default();
    let sub = tracing_subscriber::fmt()
        .with_writer(buf.clone())
        .with_max_level(tracing::Level::WARN)
        .with_ansi(false)
        .finish();
    tracing::subscriber::with_default(sub, f);
    let bytes = buf.0.lock().unwrap().clone();
    String::from_utf8(bytes).unwrap()
}

#[test]
fn classify_clear_separates_normal_revoked_from_a_mismatched_clear() {
    assert_eq!(classify_clear(STATUS_CLEARED, true), ClearOutcome::Clears);
    assert_eq!(
        classify_clear(STATUS_CLEARED, false),
        ClearOutcome::Mismatch
    );
    assert_eq!(
        classify_clear(STATUS_REVOKED, true),
        ClearOutcome::StillRevoked
    );
    assert_eq!(
        classify_clear(STATUS_REVOKED, false),
        ClearOutcome::StillRevoked
    );
}

#[test]
fn verified_clear_does_not_warn_for_a_normal_revoked_item() {
    let (_d, st) = paired();
    let revoked = rev_env("*", "srv-1", 3, STATUS_REVOKED);
    let logged = warnings_during(|| {
        assert!(!verified_clear(
            &st,
            "mcp_server",
            "srv-1",
            None,
            Some(&revoked)
        ));
    });
    assert!(logged.is_empty(), "unexpected WARN: {logged}");
}

#[test]
fn verified_clear_warns_when_a_cleared_statement_is_for_another_subject() {
    let (_d, st) = paired();
    let cleared = rev_env("*", "srv-1", 4, STATUS_CLEARED);
    let logged = warnings_during(|| {
        assert!(!verified_clear(
            &st,
            "mcp_server",
            "srv-2",
            None,
            Some(&cleared)
        ));
    });
    assert!(
        logged.contains("does not clear this artifact"),
        "expected WARN, got: {logged}"
    );
}

#[test]
fn verified_clear_does_not_warn_for_a_superseded_statement() {
    let (_d, st) = paired();
    let newer = rev_env("*", "srv-1", 5, STATUS_REVOKED);
    let older = rev_env("*", "srv-1", 3, STATUS_REVOKED);
    let logged = warnings_during(|| {
        assert!(!verified_clear(
            &st,
            "mcp_server",
            "srv-1",
            None,
            Some(&newer)
        ));
        assert!(!verified_clear(
            &st,
            "mcp_server",
            "srv-1",
            None,
            Some(&older)
        ));
    });
    assert!(logged.is_empty(), "unexpected WARN: {logged}");
}

fn many(n: usize, seq: u64) -> Vec<RevocationRecord> {
    (0..n)
        .map(|i| {
            let key = format!("srv-{i}");
            rec(&key, Some(rev_env(ORG, &key, seq, STATUS_REVOKED)))
        })
        .collect()
}

#[test]
fn a_big_snapshot_verifies_against_one_read_and_writes_nothing_when_unchanged() {
    let (_d, st) = paired();
    let revs = many(92, 5);
    let p1 = plan_revocations(&st, &revs);
    assert_eq!((p1.active.len(), p1.cleared.len()), (92, 0));
    let marks = |st: &AppState| verifier::max_seq(st, "revocation:mcp_server:srv-7:").unwrap();
    assert_eq!(marks(&st), Some(5), "the first pass records the marks");
    let before = std::fs::metadata(&st.db_path).unwrap().modified().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(20));
    let p2 = plan_revocations(&st, &revs);
    assert_eq!(p2.active.len(), 92);
    let after = std::fs::metadata(&st.db_path).unwrap().modified().unwrap();
    assert_eq!(before, after, "an unchanged snapshot writes nothing");
}

#[test]
fn a_replayed_older_clear_is_still_refused_after_a_newer_revoke() {
    let (_d, st) = paired();
    let key = "srv-1";
    let newer = rec(key, Some(rev_env(ORG, key, 9, STATUS_REVOKED)));
    let replay = rec(key, Some(rev_env(ORG, key, 3, STATUS_CLEARED)));
    let p = plan_revocations(&st, &[newer]);
    assert_eq!(p.active.len(), 1);
    let p = plan_revocations(&st, &[replay]);
    assert_eq!(p.cleared.len(), 0, "superseded: not a clear");
    assert_eq!(p.active.len(), 1);
    // Within one snapshot too: the later duplicate of the same subject.
    let both = [
        rec(key, Some(rev_env(ORG, key, 12, STATUS_REVOKED))),
        rec(key, Some(rev_env(ORG, key, 4, STATUS_CLEARED))),
    ];
    let p = plan_revocations(&st, &both);
    assert_eq!((p.active.len(), p.cleared.len()), (2, 0));
}

#[test]
fn a_cleared_statement_in_a_big_snapshot_still_clears() {
    let (_d, st) = paired();
    let mut revs = many(20, 2);
    revs.push(rec("srv-x", Some(rev_env(ORG, "srv-x", 7, STATUS_CLEARED))));
    let p = plan_revocations(&st, &revs);
    assert_eq!((p.active.len(), p.cleared.len()), (20, 1));
}

#[cfg(target_os = "linux")]
#[test]
fn a_big_snapshot_reads_a_fraction_of_what_one_open_per_statement_did() {
    fn rchar() -> u64 {
        std::fs::read_to_string("/proc/self/io")
            .unwrap()
            .lines()
            .find_map(|l| {
                l.strip_prefix("rchar: ")
                    .and_then(|v| v.trim().parse().ok())
            })
            .unwrap()
    }
    let (_d, st) = paired();
    // A state.db of a real size.
    {
        let conn = rusqlite::Connection::open(&st.db_path).unwrap();
        conn.execute_batch("CREATE TABLE pad (x BLOB)").unwrap();
        for _ in 0..60 {
            conn.execute("INSERT INTO pad VALUES (zeroblob(4000))", [])
                .unwrap();
        }
    }
    let revs = many(92, 5);
    let _ = plan_revocations(&st, &revs);
    let b = rchar();
    let _ = plan_revocations(&st, &revs);
    let batched = rchar() - b;
    let b = rchar();
    for r in &revs {
        let _ = verified_clear(
            &st,
            &r.artifact_type,
            &r.artifact_key,
            None,
            r.signed.as_ref(),
        );
    }
    let per_statement = rchar() - b;
    // `verified_clear` itself now opens one session per call, so it stands in
    // for the old one-open-per-statement cost.
    println!("READ batched {batched} bytes, one open per statement {per_statement} bytes");
    assert!(
        batched * 5 < per_statement,
        "batched read {batched} bytes, per statement {per_statement}"
    );
}

/// The replay-protection counter could not be saved: a clear must not be
/// honoured (fail closed); the next pass retries.
#[test]
fn a_clear_is_not_honoured_when_its_counter_cannot_be_saved() {
    let (_d, st) = paired();
    {
        let conn = rusqlite::Connection::open(&st.db_path).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER no_marks BEFORE INSERT ON signed_seq \
             BEGIN SELECT RAISE(ABORT, 'disk full'); END;",
        )
        .unwrap();
    }
    let revs = [rec("srv-x", Some(rev_env(ORG, "srv-x", 7, STATUS_CLEARED)))];
    let p = plan_revocations(&st, &revs);
    assert_eq!((p.active.len(), p.cleared.len()), (1, 0), "stays revoked");
    assert!(!verified_clear(
        &st,
        "mcp_server",
        "srv-x",
        None,
        revs[0].signed.as_ref()
    ));
    // The disk recovers: the same statement now clears.
    {
        let conn = rusqlite::Connection::open(&st.db_path).unwrap();
        conn.execute_batch("DROP TRIGGER no_marks").unwrap();
    }
    let p = plan_revocations(&st, &revs);
    assert_eq!((p.active.len(), p.cleared.len()), (0, 1));
}
