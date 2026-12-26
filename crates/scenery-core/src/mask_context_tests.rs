#![allow(clippy::unwrap_used)]

use super::*;
use crate::home::{HomeOverride, TEST_ENV_LOCK};
use crate::path_key;

fn lock() -> std::sync::MutexGuard<'static, ()> {
    TEST_ENV_LOCK.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(windows)]
#[test]
fn current_names_the_account_the_profile_and_the_computer() {
    let _l = lock();
    MaskContext::reset();
    let ctx = MaskContext::current();
    let account = account_name().unwrap();
    assert!(ctx.user_names.contains(&account), "{ctx:?}");
    let computer = std::env::var("COMPUTERNAME").unwrap();
    assert!(
        ctx.host_names
            .iter()
            .any(|h| h.eq_ignore_ascii_case(&computer)),
        "{ctx:?}"
    );
    let home = crate::home::home_dir().unwrap();
    assert_eq!(ctx.homes[0], path_key::stored(&home));
    let profile = home.file_name().unwrap().to_string_lossy().into_owned();
    assert!(
        ctx.user_names
            .iter()
            .any(|n| n.to_lowercase() == profile.to_lowercase()),
        "{ctx:?}"
    );
}

#[test]
fn home_override_resets_the_cache() {
    let _l = lock();
    let a = tempfile::tempdir().unwrap();
    let _g = HomeOverride::set(a.path());
    assert_eq!(MaskContext::current().homes[0], path_key::stored(a.path()));
    let b = tempfile::tempdir().unwrap();
    {
        let _g2 = HomeOverride::set(b.path());
        assert_eq!(MaskContext::current().homes[0], path_key::stored(b.path()));
    }
    assert_eq!(MaskContext::current().homes[0], path_key::stored(a.path()));
}

#[test]
fn for_home_is_one_home_and_no_names() {
    let home = std::path::Path::new("/Users/adam");
    let ctx = MaskContext::for_home(home);
    assert_eq!(ctx.homes, vec![path_key::stored(home)]);
    assert!(ctx.user_names.is_empty() && ctx.host_names.is_empty());
}

#[cfg(debug_assertions)]
#[test]
fn test_context_holds_until_the_guard_drops_even_on_panic() {
    let _l = lock();
    let before = MaskContext::current();
    let ctx = MaskContext {
        homes: vec![r"C:\Users\zed".into()],
        ..Default::default()
    };
    {
        let _g = MaskContext::set_for_test(ctx.clone());
        assert_eq!(*MaskContext::current(), ctx);
    }
    assert_eq!(MaskContext::current(), before);
    let r = std::panic::catch_unwind(|| {
        let _g = MaskContext::set_for_test(ctx.clone());
        panic!("inside the guard");
    });
    assert!(r.is_err());
    assert_eq!(MaskContext::current(), before);
}
