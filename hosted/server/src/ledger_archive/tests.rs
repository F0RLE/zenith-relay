use super::*;

#[test]
fn interruption_before_index_publication_and_unbalanced_postings_are_not_restored() {
    let tmp = crate::fixture_files::private_root();
    let path = tmp.path().join("interrupted");
    let scope = Scope {
        installation: Uuid::new_v4(),
        workspace: Uuid::new_v4(),
        snapshot: Uuid::new_v4(),
    };
    let key = tmp.path().join("key");
    vault::write_private(&key, &[42; 32], atomicwrites::DisallowOverwrite).unwrap();
    let mut value = serde_json::json!({
        "id":Uuid::new_v4(),
        "entries":[{"id":Uuid::new_v4(),"posted_us":1,"kind":"payment_credit","lines":[
            {"sequence":1,"account":Uuid::new_v4(),"kind":"customer_available","amount":123},
            {"sequence":2,"account":Uuid::new_v4(),"kind":"payment_clearing","amount":-123}
        ]}]
    });
    let op = serde_json::from_value(value.clone()).unwrap();
    let mut replay = Replay::default();
    replay.apply(&op, false).unwrap();
    assert_eq!(replay.totals.balance(), 123);
    let mut pages = Vec::new();
    {
        let writer = Archive::new(scope, &key, &path, true).unwrap();
        writer.flush(&mut pages, &mut vec![op]).unwrap();
        assert_eq!(pages.len(), 1);
        // Simulate the writer going away after the last page.
    }
    assert!(scope.verify(&key, &path).is_err());
    assert!(!path.join(INDEX).exists());
    assert!(Archive::new(scope, &key, &path, true).is_err());
    value["entries"][0]["lines"][1]["amount"] = (-124).into();
    let op = serde_json::from_value(value).unwrap();
    assert!(Replay::default().apply(&op, false).is_err());
}
