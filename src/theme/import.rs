use std::{
    fs,
    io::{self, Write},
    path::Path,
};

use super::{ThemeDefinition, theme_directory};

pub(crate) fn import_theme(path: &Path) -> io::Result<ThemeDefinition> {
    import_into(path, &theme_directory()?)
}

fn import_into(path: &Path, directory: &Path) -> io::Result<ThemeDefinition> {
    let invalid = || io::Error::from(io::ErrorKind::InvalidData);
    let stem = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .ok_or_else(invalid)?;
    if !path
        .extension()
        .is_some_and(|ext| ext.eq_ignore_ascii_case("toml"))
    {
        return Err(invalid());
    }
    let source = fs::read_to_string(path)?;
    let mut theme = ThemeDefinition::parse(&source)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;

    fs::create_dir_all(directory)?;
    let mut file = format!("{stem}.toml");
    // Never replace a file backing a saved choice. Reuse an identical import.
    for number in 2.. {
        let target = directory.join(&file);
        match fs::File::create_new(&target) {
            Ok(mut output) => {
                if let Err(error) = output.write_all(source.as_bytes()) {
                    let _ = fs::remove_file(target);
                    return Err(error);
                }
                break;
            }
            Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                if fs::symlink_metadata(&target)?.is_file()
                    && fs::read(&target).is_ok_and(|bytes| bytes == source.as_bytes())
                {
                    break;
                }
                file = format!("{stem} {number}.toml");
            }
            Err(error) => return Err(error),
        }
    }
    theme.file = Some(file);
    Ok(theme)
}

#[cfg(test)]
mod tests {
    use super::*;

    const EXAMPLE: &str = include_str!("../../docs/themes/example.toml");

    #[test]
    fn imports_survive_restart_and_collisions_preserve_both_files() {
        let root = std::env::temp_dir().join(format!("michelle-import-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let directory = root.join("themes");
        let source = root.join("palette.toml");
        fs::write(&source, EXAMPLE).unwrap();
        let original = import_into(&source, &directory).unwrap();
        assert!(original.is_custom());
        assert_eq!(original.file.as_deref(), Some("palette.toml"));

        let light = EXAMPLE
            .split_once("[dark]")
            .unwrap()
            .0
            .replace("Example", "Another");
        fs::write(&source, light).unwrap();
        let other = import_into(&source, &directory).unwrap();
        assert!(other.supports(false) && !other.supports(true));
        assert_ne!(other.file, original.file);
        assert_eq!(import_into(&source, &directory).unwrap().file, other.file);
        let mut catalog = ThemeDefinition::bundled();
        let bundled = catalog.len();
        ThemeDefinition::insert_custom(&mut catalog, original.clone());
        ThemeDefinition::insert_custom(&mut catalog, other.clone());
        ThemeDefinition::insert_custom(&mut catalog, original.clone());
        assert_eq!(catalog.len(), bundled + 2);
        assert!(catalog[..bundled].iter().all(|theme| !theme.is_custom()));
        assert_eq!(catalog[bundled].file, other.file);
        assert_eq!(catalog[bundled + 1].file, original.file);

        let loaded = ThemeDefinition::load_directory(&directory).unwrap();
        assert_eq!(loaded.len(), 2);
        assert_eq!(loaded[0].file, other.file);
        assert_eq!(loaded[1].name, original.name);
        fs::remove_dir_all(root).unwrap();
    }

    #[test]
    fn invalid_import_leaves_the_catalog_untouched() {
        let root = std::env::temp_dir().join(format!("michelle-import-{}", uuid::Uuid::new_v4()));
        fs::create_dir(&root).unwrap();
        let directory = root.join("themes");
        let source = root.join("broken.toml");
        fs::write(&source, "name = 'No palette'").unwrap();
        assert_eq!(
            import_into(&source, &directory).unwrap_err().kind(),
            io::ErrorKind::InvalidData
        );
        assert!(!directory.exists());
        fs::remove_dir_all(root).unwrap();
    }
}
