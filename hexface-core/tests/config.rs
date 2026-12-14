use hexface_core::config::{Error, Key, MemoryStore, Scope, Store, Value};
use hexface_core::config::{MAX_XFCONF_VALUE_BYTES, XfconfValue as X};

fn key(path: &str) -> Key<'_> {
    Key::new("example", path, Scope::Property).unwrap()
}

#[test]
fn channel_and_path_boundaries() {
    for c in ["", "x/x", "x+y", "<x>", &"a".repeat(256)] {
        assert!(matches!(
            Key::new(c, "/x", Scope::Property),
            Err(Error::InvalidChannel)
        ));
    }
    for p in [
        "",
        "/",
        "/x/",
        "a",
        "//",
        "/x//y",
        "/x y",
        "/é",
        &format!("/{}", "a".repeat(1024)),
    ] {
        assert!(matches!(
            Key::new("x", p, Scope::Property),
            Err(Error::InvalidProperty)
        ));
    }
    assert!(Key::new("x", "", Scope::RecursiveReset).is_err());
    assert!(Key::new("x", "/", Scope::RecursiveReset).is_ok());
    assert_eq!(Key::new("x", "", Scope::Tree).unwrap().path(), "/");
    assert!(
        Key::new(
            &"a".repeat(255),
            &format!("/{}", "a".repeat(1023)),
            Scope::Property
        )
        .is_ok()
    );
}

#[test]
fn checked_values() {
    for bad in [
        X::Double(f64::NAN),
        X::String("a\0b".into()),
        X::Array(vec![X::Array(vec![])]),
        X::String("a".repeat(MAX_XFCONF_VALUE_BYTES - 7)),
    ] {
        assert_eq!(Value::new(bad), Err(Error::InvalidValue));
    }
    assert_ne!(
        Value::strings(vec![]).unwrap(),
        Value::new(X::Array(vec![])).unwrap()
    );
}

#[test]
fn absent_is_distinct_from_empty_and_zero() {
    let mut store = MemoryStore::default();
    let k = key("/value");
    assert_eq!(store.get(k), Ok(None));
    for x in [
        X::Bool(false),
        X::I32(0),
        X::U32(0),
        X::String(String::new()),
        X::Array(vec![]),
    ] {
        let v = Value::new(x).unwrap();
        assert_eq!(store.set(k, v.clone()), Ok(true));
        assert_eq!(store.set(k, v.clone()), Ok(false));
        assert_eq!(store.get(k), Ok(Some(&v)));
    }
    assert_eq!(
        store.get(Key::new("other", "/value", Scope::Property).unwrap()),
        Ok(None)
    );
}

#[test]
fn rejecting_over_budget_replacement_preserves_prior_value() {
    let mut store = MemoryStore::default();
    let large = Value::new(X::String("x".repeat(MAX_XFCONF_VALUE_BYTES - 8))).unwrap();
    for index in 0..31 {
        store
            .set(key(&format!("/p{index}")), large.clone())
            .unwrap();
    }
    let before = Value::new(X::Bool(true)).unwrap();
    let k = key("/small");
    store.set(k, before.clone()).unwrap();
    assert_eq!(store.set(k, large.clone()), Err(Error::WriteFailure));
    assert_eq!(store.get(k), Ok(Some(&before)));
    store.reset(key("/p0"), false).unwrap();
    assert_eq!(store.set(k, large), Ok(true));
}
