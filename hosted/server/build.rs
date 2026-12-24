use std::{collections::BTreeMap, env, fs, path::PathBuf};

const DICTIONARIES: &str = "../web/src/i18n/messages";
const MAIL_PREFIX: &str = "customer.mail.";

fn main() {
    println!("cargo:rerun-if-changed=migrations");
    println!("cargo:rerun-if-changed={DICTIONARIES}");

    let mut catalogs = BTreeMap::new();
    for entry in fs::read_dir(DICTIONARIES).expect("read Hosted dictionaries") {
        let path = entry.expect("read Hosted dictionary entry").path();
        if path.extension().and_then(|ext| ext.to_str()) != Some("json") {
            continue;
        }
        let locale = path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .expect("UTF-8 locale code");
        let source =
            fs::read(&path).unwrap_or_else(|err| panic!("cannot read {locale} dictionary: {err}"));
        let messages: BTreeMap<String, String> = serde_json::from_slice(&source)
            .unwrap_or_else(|err| panic!("invalid {locale} dictionary: {err}"));
        let mail: BTreeMap<_, _> = messages
            .into_iter()
            .filter_map(|(key, text)| {
                let key = key.strip_prefix(MAIL_PREFIX)?;
                assert!(
                    !text.trim().is_empty(),
                    "empty {locale} mail message: {key}"
                );
                Some((key.to_owned(), text))
            })
            .collect();
        catalogs.insert(locale.to_owned(), mail);
    }
    let english = catalogs.get("en").expect("English Hosted dictionary");
    assert!(!english.is_empty(), "missing English mail messages");
    for (locale, mail) in &catalogs {
        assert!(
            mail.keys().eq(english.keys()),
            "{locale} mail keys do not match English"
        );
    }

    let out = PathBuf::from(env::var_os("OUT_DIR").expect("Cargo OUT_DIR"));
    let mail = serde_json::to_vec(&catalogs).expect("serialize bundled email translations");
    fs::write(out.join("email-translations.json"), mail).expect("write bundled email translations");
}
