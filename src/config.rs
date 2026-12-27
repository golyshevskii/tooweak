//! `[tool.tooweak]` in the `pyproject.toml` of the directory tooweak runs in.
//!
//! `pytest` is the test command as a list of arguments, `exclude` lists paths that are never
//! mutated, `fast-mode = false` gives every mutation a new pytest process, and `diff-only = true` is
//! `--diff-only` for every check with `--diff`. No file or no table means the defaults; any other key
//! is an error that names it.

use std::path::{Path, PathBuf};

#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Config {
    pub(crate) pytest: Vec<String>,
    /// Canonical once [`load`] returned them.
    pub(crate) exclude: Vec<PathBuf>,
    pub(crate) fast_mode: bool,
    /// `--diff-only` for every check with `--diff`.
    pub(crate) diff_only: bool,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            pytest: ["python", "-m", "pytest"].map(String::from).to_vec(),
            exclude: Vec::new(),
            fast_mode: true,
            diff_only: false,
        }
    }
}

pub(crate) fn load(dir: &Path) -> Result<Config, String> {
    let path = dir.join("pyproject.toml");
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text)
            .and_then(|config| resolved(dir, config))
            .map_err(|error| format!("{}: {error}", path.display())),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Config::default()),
        Err(error) => Err(format!("cannot read {}: {error}", path.display())),
    }
}

/// `config` with canonical `exclude` paths.
fn resolved(dir: &Path, mut config: Config) -> Result<Config, String> {
    for entry in &mut config.exclude {
        let path = dir.join(&*entry);
        // Looked up as written first: macOS resolves `file.py/..`, which does not exist.
        let real = match path.metadata() {
            _ if entry.as_os_str().is_empty() => Err("an empty path".into()),
            Ok(_) => path.canonicalize().map_err(|error| error.to_string()),
            Err(error) => Err(error.to_string()),
        };
        *entry = real.map_err(|error| format!("`exclude`: `{}`: {error}", entry.display()))?;
    }
    Ok(config)
}

fn parse(text: &str) -> Result<Config, String> {
    let document: toml::Table = text.parse().map_err(|error| at(text, &error))?;
    let Some(tool) = document.get("tool") else {
        return Ok(Config::default());
    };
    let Some(table) = tool.get("tooweak") else {
        return Ok(Config::default());
    };
    let table = table.as_table().ok_or("`tool.tooweak` must be a table")?;
    let mut config = Config::default();
    for (key, value) in table {
        if key == "fast-mode" {
            config.fast_mode = value.as_bool().ok_or("`fast-mode` must be true or false")?;
            continue;
        }
        if key == "diff-only" {
            config.diff_only = value.as_bool().ok_or("`diff-only` must be true or false")?;
            continue;
        }
        if key != "pytest" && key != "exclude" {
            return Err(format!("unknown key `{key}` in `[tool.tooweak]`"));
        }
        let strings = strings(value).ok_or(format!("`{key}` must be a list of strings"))?;
        match key.as_str() {
            "pytest" if strings.is_empty() => return Err("`pytest` must not be empty".into()),
            "pytest" => config.pytest = strings,
            _ => config.exclude = strings.into_iter().map(PathBuf::from).collect(),
        }
    }
    Ok(config)
}

/// `error` on one line, with its place in `text`.
fn at(text: &str, error: &toml::de::Error) -> String {
    let message = error.message().replace('\n', ", ");
    let before = error.span().and_then(|span| text.get(..span.start));
    before.map_or(message.clone(), |before| {
        let line = before.matches('\n').count() + 1;
        let start = before.rfind('\n').map_or(0, |end| end + 1);
        let column = before[start..].chars().count() + 1;
        format!("line {line}, column {column}: {message}")
    })
}

fn strings(value: &toml::Value) -> Option<Vec<String>> {
    value
        .as_array()?
        .iter()
        .map(|item| item.as_str().map(String::from))
        .collect()
}

#[cfg(test)]
mod tests {
    use std::fs;

    use super::*;

    #[test]
    fn no_table_means_the_defaults() {
        assert_eq!(parse("[project]\nname = \"x\"\n"), Ok(Config::default()));
        assert_eq!(Config::default().pytest, ["python", "-m", "pytest"]);
    }

    #[test]
    fn a_toml_error_takes_one_line_with_its_place() {
        for (text, place) in [
            (
                "[tool.tooweak\n",
                "line 1, column 14: unclosed table, expected `]`",
            ),
            ("[a]\r\nb = 1\r\n\u{e9} = 2\r\n", "line 3, column 1: "),
            ("[a]\n\u{430} = 'x", "line 2, column 1: "),
            ("a = 'x\n", "line 1, column 7: "),
        ] {
            let error = parse(text).expect_err("not TOML");
            assert!(error.starts_with(place), "{text:?}: {error}");
            assert!(!error.contains('\n'), "{error}");
        }
    }

    #[test]
    fn both_keys_are_read() {
        let config = parse(
            "[tool.tooweak]\npytest = [\"uv\", \"run\", \"pytest\", \"tests\"]\nexclude = [\"src/gen\"]\n",
        );
        assert_eq!(
            config,
            Ok(Config {
                pytest: vec!["uv".into(), "run".into(), "pytest".into(), "tests".into()],
                exclude: vec![PathBuf::from("src/gen")],
                fast_mode: true,
                diff_only: false,
            })
        );
    }

    #[test]
    fn fast_mode_is_on_unless_turned_off() {
        assert!(Config::default().fast_mode);
        let config = parse("[tool.tooweak]\nfast-mode = false\n");
        assert!(config.is_ok_and(|config| !config.fast_mode));
        assert_eq!(
            parse("[tool.tooweak]\nfast-mode = \"yes\"\n"),
            Err("`fast-mode` must be true or false".into())
        );
    }

    #[test]
    fn diff_only_is_off_unless_turned_on() {
        assert!(!Config::default().diff_only);
        let config = parse("[tool.tooweak]\ndiff-only = true\n");
        assert!(config.is_ok_and(|config| config.diff_only));
        assert_eq!(
            parse("[tool.tooweak]\ndiff-only = 1\n"),
            Err("`diff-only` must be true or false".into())
        );
    }

    #[test]
    fn an_unknown_key_is_named() {
        for text in [
            "[tool.tooweak]\nexlude = [\"x\"]\n",
            "[tool.tooweak]\nexlude = 1\n",
        ] {
            let error = parse(text).expect_err("unknown key");
            assert!(error.contains("unknown key `exlude`"), "{error}");
        }
    }

    #[test]
    fn wrong_shapes_are_errors_that_name_the_key() {
        for (text, key) in [
            ("[tool.tooweak]\npytest = \"pytest\"\n", "pytest"),
            ("[tool.tooweak]\npytest = []\n", "pytest"),
            ("[tool.tooweak]\npytest = [1]\n", "pytest"),
            ("[tool.tooweak]\nexclude = [true]\n", "exclude"),
            ("[tool]\ntooweak = 1\n", "tool.tooweak"),
        ] {
            let error = parse(text).expect_err(text);
            assert!(error.contains(key), "{text}: {error}");
        }
    }

    #[test]
    fn a_missing_file_means_the_defaults_and_an_unreadable_one_is_an_error() {
        let dir = tempfile::tempdir().expect("a temp dir");
        assert_eq!(load(dir.path()), Ok(Config::default()));
        fs::create_dir(dir.path().join("pyproject.toml")).expect("a directory");
        assert!(load(dir.path()).is_err_and(|error| error.starts_with("cannot read")));
        fs::remove_dir(dir.path().join("pyproject.toml")).expect("removed");
        fs::write(dir.path().join("pyproject.toml"), "[tool.tooweak]\nx = 1\n").expect("written");
        assert!(
            load(dir.path()).is_err_and(|error| error.contains("pyproject.toml: unknown key `x`"))
        );
    }

    #[test]
    fn invalid_toml_is_an_error() {
        assert!(parse("[tool.tooweak\n").is_err());
    }
}
