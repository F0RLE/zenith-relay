use super::{Application, Error, WATCH};
use std::{io, path::Path};
use winreg::{
    RegKey,
    enums::{HKEY_CURRENT_USER, KEY_QUERY_VALUE, KEY_SET_VALUE},
};

const RUN: &str = r"Software\Microsoft\Windows\CurrentVersion\Run";
const VALUE: &str = if cfg!(debug_assertions) {
    "Zenith Relay Dev - Client Start"
} else {
    "Zenith Relay - Client Start"
};

// Stable on-disk flags. Zero clients means remove our Run value, not a
// permanently idle helper. The installer also checks this exact command.
const FLAGS: [(Application, u8); 3] = [
    (Application::Chatgpt, 1),
    (Application::ClaudeDesktop, 2),
    (Application::Opencode, 4),
];

pub(super) fn selection(apps: &[Application]) -> Result<u8, Error> {
    let mask = FLAGS
        .iter()
        .filter(|(app, _)| apps.contains(app))
        .fold(0u8, |bits, (_, flag)| bits | flag);
    if mask.count_ones() as usize != apps.len() {
        return Err(Error::Unavailable);
    }
    Ok(mask)
}

pub(super) fn clients(value: &str) -> Result<Vec<Application>, Error> {
    let [digit @ b'1'..=b'7'] = value.as_bytes() else {
        return Err(Error::Unavailable);
    };
    Ok(FLAGS
        .into_iter()
        .filter_map(|(app, flag)| ((digit - b'0') & flag != 0).then_some(app))
        .collect())
}

fn prefix(exe: &Path) -> Result<String, Error> {
    let path = exe.to_str().ok_or(Error::Unavailable)?;
    if !exe.is_absolute() || path.contains('"') || path.chars().any(char::is_control) {
        return Err(Error::Unavailable);
    }
    Ok(format!("\"{path}\" {WATCH} "))
}

fn parse(exe: &Path, value: Option<&str>) -> Result<Vec<Application>, Error> {
    let Some(value) = value else {
        return Ok(Vec::new());
    };
    let prefix = prefix(exe)?;
    let Some(command) = value.get(..prefix.len()) else {
        return Err(Error::OtherCopy);
    };
    if !command.eq_ignore_ascii_case(&prefix) {
        return Err(Error::OtherCopy);
    }
    clients(&value[prefix.len()..])
}

fn read_value(key: &RegKey) -> Result<Option<String>, Error> {
    match key.get_value(VALUE) {
        Ok(value) => Ok(Some(value)),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(error) => Err(error.into()),
    }
}

pub(super) fn read(exe: &Path) -> Result<Vec<Application>, Error> {
    match RegKey::predef(HKEY_CURRENT_USER).open_subkey_with_flags(RUN, KEY_QUERY_VALUE) {
        Ok(key) => parse(exe, read_value(&key)?.as_deref()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(error) => Err(error.into()),
    }
}

fn update(
    exe: &Path,
    current: Option<&str>,
    apps: &[Application],
    expected: &[Application],
) -> Result<Option<String>, Error> {
    if selection(&parse(exe, current)?)? != selection(expected)? {
        return Err(Error::Changed);
    }
    let mask = selection(apps)?;
    if mask == 0 {
        return Ok(None);
    }
    let value = format!("{}{mask}", prefix(exe)?);
    if value.encode_utf16().count() > 260 {
        return Err(Error::Unavailable);
    }
    Ok(Some(value))
}

pub(super) fn save(
    exe: &Path,
    apps: &[Application],
    expected: &[Application],
) -> Result<Vec<Application>, Error> {
    save_under(&RegKey::predef(HKEY_CURRENT_USER), exe, apps, expected)
}

fn save_under(
    user: &RegKey,
    exe: &Path,
    apps: &[Application],
    expected: &[Application],
) -> Result<Vec<Application>, Error> {
    let access = KEY_QUERY_VALUE | KEY_SET_VALUE;
    let key = match user.open_subkey_with_flags(RUN, access) {
        Ok(key) => key,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            if update(exe, None, apps, expected)?.is_none() {
                return Ok(Vec::new());
            }
            user.create_subkey_with_flags(RUN, access)?.0
        }
        Err(error) => return Err(error.into()),
    };
    let current = read_value(&key)?;
    let next = update(exe, current.as_deref(), apps, expected)?;
    if next != current {
        if let Some(value) = &next {
            key.set_value(VALUE, value)?;
        } else {
            key.delete_value(VALUE)?;
        }
    }
    let actual = read_value(&key)?;
    if actual != next {
        return Err(Error::Changed);
    }
    parse(exe, actual.as_deref())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn disabling_removes_only_our_value_in_a_private_registry_file() {
        // Load a fresh process-private hive, never the user's startup key.
        let root = crate::files::test_temp_root("client-start");
        let user = RegKey::load_app_key(root.join("fixture.dat"), true).unwrap();
        let exe = Path::new(r"C:\Тест\Zenith Relay.exe");
        let apps = [Application::ClaudeDesktop, Application::Opencode];
        assert!(save_under(&user, exe, &[], &[]).unwrap().is_empty());
        assert!(user.open_subkey(RUN).is_err());
        assert_eq!(save_under(&user, exe, &apps, &[]).unwrap(), apps);
        let key = user
            .open_subkey_with_flags(RUN, KEY_QUERY_VALUE | KEY_SET_VALUE)
            .unwrap();
        key.set_value("Unrelated", &"keep").unwrap();
        assert_eq!(save_under(&user, exe, &[], &[]), Err(Error::Changed));
        assert_eq!(
            read_value(&key).unwrap().as_deref(),
            Some(r#""C:\Тест\Zenith Relay.exe" --watch-clients 6"#)
        );
        assert!(save_under(&user, exe, &[], &apps).unwrap().is_empty());
        assert_eq!(read_value(&key).unwrap(), None);
        assert_eq!(key.get_value::<String, _>("Unrelated").unwrap(), "keep");
        drop(key);
        drop(user);
        std::fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn exact_command_round_trips_all_subsets_and_removes_the_last_one() {
        let exe = Path::new(r"C:\Тест & папка\Zenith Relay.exe");
        assert!(parse(exe, None).unwrap().is_empty());
        for mask in 1..=7 {
            let apps = clients(&mask.to_string()).unwrap();
            let value = update(exe, None, &apps, &[]).unwrap().unwrap();
            assert_eq!(
                value,
                format!("\"C:\\Тест & папка\\Zenith Relay.exe\" --watch-clients {mask}")
            );
            assert_eq!(parse(exe, Some(&value)).unwrap(), apps);
            assert_eq!(update(exe, Some(&value), &[], &apps).unwrap(), None);
        }
    }

    #[test]
    fn reject_stale_edits_foreign_programs_duplicate_clients_and_extra_arguments() {
        let exe = Path::new(r"C:\App\relay.exe");
        let value = update(exe, None, &Application::ALL, &[]).unwrap().unwrap();
        assert_eq!(update(exe, Some(&value), &[], &[]), Err(Error::Changed));
        assert_eq!(
            update(
                Path::new(r"D:\relay.exe"),
                Some(&value),
                &[],
                &Application::ALL
            ),
            Err(Error::OtherCopy)
        );
        assert!(selection(&[Application::Chatgpt; 2]).is_err());
        for invalid in ["0", "8", "03", "", "7 --tray", "1 123", "-1"] {
            assert!(clients(invalid).is_err());
        }
        let long = format!("C:\\{}\\relay.exe", "a".repeat(252));
        assert!(update(Path::new(&long), None, &Application::ALL, &[]).is_err());
    }
}
