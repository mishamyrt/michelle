//! Shared by the draft preview and the daemon that creates the checkout.
use std::collections::HashSet;
use uuid::Uuid;

pub const MAX_BYTES: usize = 48;

/// Keep an explicit name a single safe path component and Git ref segment.
/// Unlike the automatic prompt summary, a name may contain more than six words.
pub fn normalize(input: &str) -> Option<String> {
    let mut name = String::new();
    let mut separator = false;
    for ch in input.chars().flat_map(char::to_lowercase) {
        let mut ascii = [0; 4];
        let part = match ch {
            'a'..='z' | '0'..='9' => ch.encode_utf8(&mut ascii) as &str,
            'ё' => "yo",
            'а'..='я' => {
                const RUSSIAN: [&str; 32] = [
                    "a", "b", "v", "g", "d", "e", "zh", "z", "i", "y", "k", "l", "m", "n", "o",
                    "p", "r", "s", "t", "u", "f", "kh", "ts", "ch", "sh", "shch", "", "y", "", "e",
                    "yu", "ya",
                ];
                RUSSIAN[ch as usize - 'а' as usize]
            }
            _ => {
                separator = !name.is_empty();
                continue;
            }
        };
        if part.is_empty() {
            continue;
        }
        if name.len() + usize::from(separator) + part.len() > MAX_BYTES {
            break;
        }
        if separator {
            name.push('-');
            separator = false;
        }
        name.push_str(part);
    }
    (!name.is_empty()).then_some(name)
}

pub fn branch(name: &str) -> String {
    format!("michelle/{name}")
}

/// Ensure even a suffixed suggestion can be edited and submitted unchanged.
pub fn available(slug: &str, session_id: Uuid, occupied: &HashSet<String>) -> Option<String> {
    candidates(slug, session_id).find(|name| !occupied.contains(name))
}

fn candidates(slug: &str, session_id: Uuid) -> impl Iterator<Item = String> + '_ {
    let suffixed = move |suffix: &str| {
        let prefix = &slug[..slug.floor_char_boundary(MAX_BYTES - suffix.len() - 1)];
        format!("{}-{suffix}", prefix.trim_end_matches('-'))
    };
    std::iter::once_with(|| slug.to_owned())
        .chain((2..=100).map(move |index| suffixed(&index.to_string())))
        .chain(std::iter::once_with(move || {
            suffixed(&session_id.simple().to_string()[..8])
        }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn typed_names_are_safe_and_preserve_explicit_words() {
        assert_eq!(normalize("Fix Scrolling").as_deref(), Some("fix-scrolling"));
        assert_eq!(
            normalize("Новая авторизация").as_deref(),
            Some("novaya-avtorizatsiya")
        );
        assert_eq!(
            normalize("  ../../Feature//Login  ").as_deref(),
            Some("feature-login")
        );
        assert_eq!(normalize("a b c d e f g").as_deref(), Some("a-b-c-d-e-f-g"));
        assert_eq!(normalize(" /.. 💫 "), None);
        let slug = normalize(&"я".repeat(80)).unwrap();
        for name in candidates(&slug, Uuid::nil()) {
            assert_eq!(normalize(&name).as_ref(), Some(&name));
        }
    }
}
