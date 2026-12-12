use super::{AppSettings, ThemeDefinition, theme_directory};
use std::{fs, io, path::Path};

pub(crate) fn delete_theme(file: &str) -> io::Result<()> {
    delete_from(&theme_directory()?, file)
}

fn delete_from(directory: &Path, file: &str) -> io::Result<()> {
    // Only catalog filenames are valid here, never a bundled ID or an import source path.
    let path = Path::new(file);
    if path.file_name() != Some(path.as_os_str())
        || path.extension().is_none_or(|ext| ext != "toml")
    {
        return Err(io::ErrorKind::InvalidInput.into());
    }
    match fs::remove_file(directory.join(path)) {
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
        result => result,
    }
}

impl ThemeDefinition {
    pub(crate) fn forget_custom(
        themes: &mut Vec<Self>,
        settings: &mut AppSettings,
        file: &str,
    ) -> bool {
        themes.retain(|theme| theme.file.as_deref() != Some(file));
        let mut changed = false;
        for choice in [&mut settings.light_theme, &mut settings.dark_theme] {
            if choice.as_deref() == Some(file) {
                *choice = None;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn deletes_only_the_catalog_copy_and_accepts_a_missing_file() {
        let root = std::env::temp_dir().join(format!("michelle-delete-{}", uuid::Uuid::new_v4()));
        let directory = root.join("themes");
        fs::create_dir_all(&directory).unwrap();
        let source = root.join("original.toml");
        fs::write(&source, "original").unwrap();
        fs::copy(&source, directory.join("original.toml")).unwrap();
        for invalid in [
            "../original.toml",
            "builtin/rosewood",
            "other.txt",
            source.to_str().unwrap(),
        ] {
            assert_eq!(
                delete_from(&directory, invalid).unwrap_err().kind(),
                io::ErrorKind::InvalidInput
            );
        }
        delete_from(&directory, "original.toml").unwrap();
        assert!(!directory.join("original.toml").exists());
        delete_from(&directory, "original.toml").unwrap();
        assert_eq!(fs::read_to_string(source).unwrap(), "original");
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn resets_only_modes_using_the_deleted_file() {
        for light in [false, true] {
            for dark in [false, true] {
                let mut themes = ThemeDefinition::bundled();
                let custom = ThemeDefinition {
                    file: Some("custom.toml".into()),
                    ..Default::default()
                };
                let other = themes[1].file.clone();
                let mut settings = AppSettings {
                    light_theme: if light {
                        custom.file.clone()
                    } else {
                        other.clone()
                    },
                    dark_theme: if dark {
                        custom.file.clone()
                    } else {
                        other.clone()
                    },
                    ..Default::default()
                };
                themes.push(custom);
                assert_eq!(
                    ThemeDefinition::forget_custom(&mut themes, &mut settings, "custom.toml"),
                    light || dark
                );
                assert!(!themes.iter().any(ThemeDefinition::is_custom));
                assert_eq!(
                    settings.light_theme,
                    if light { None } else { other.clone() }
                );
                assert_eq!(settings.dark_theme, if dark { None } else { other });
            }
        }
    }
}
