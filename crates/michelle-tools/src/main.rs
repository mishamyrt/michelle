use std::{env, fs, path::Path, process::Command};

use anyhow::{Context, Result, bail, ensure};
use serde_json::Value;

mod cua_api;
mod dev;
mod smoke;

fn main() -> Result<()> {
    env::set_current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))?;
    let args = env::args().skip(1).collect::<Vec<_>>();
    match args
        .iter()
        .map(String::as_str)
        .collect::<Vec<_>>()
        .as_slice()
    {
        ["dev"] => dev::run(),
        ["cua-api", helper, destination] => cua_api::write(helper, Path::new(destination)),
        ["cua-smoke", repl, helper] => smoke::computer_use(repl, helper, false),
        ["cua-smoke", repl, helper, "--expect-cursor"] => smoke::computer_use(repl, helper, true),
        ["repl-smoke", repl] => smoke::repl(repl),
        ["check-locales"] => check_locales(),
        ["version"] => {
            let metadata: Value = serde_json::from_slice(&output(Command::new("cargo").args([
                "metadata",
                "--locked",
                "--no-deps",
                "--format-version",
                "1",
            ]))?)?;
            let version = metadata["packages"]
                .as_array()
                .context("missing packages")?
                .iter()
                .find(|package| package["name"] == "michelle")
                .and_then(|package| package["version"].as_str())
                .context("missing Michelle version")?;
            println!("{version}");
            Ok(())
        }
        ["release-notes", version] => {
            let changelog = fs::read_to_string("CHANGELOG.md").unwrap_or_default();
            println!(
                "{}",
                release_notes(&changelog, version).unwrap_or("See CHANGELOG.md for details.")
            );
            Ok(())
        }
        ["homebrew-cask", tag, checksum, url] => {
            print!("{}", homebrew_cask(tag, checksum, url)?);
            Ok(())
        }
        _ => bail!(
            "Usage: michelle-tools <dev|cua-api|cua-smoke|repl-smoke|check-locales|version|release-notes|homebrew-cask>"
        ),
    }
}

fn output(command: &mut Command) -> Result<Vec<u8>> {
    let output = command
        .output()
        .with_context(|| format!("running {command:?}"))?;
    ensure!(
        output.status.success(),
        "{command:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    Ok(output.stdout)
}

fn check_locales() -> Result<()> {
    use std::collections::BTreeMap;
    let english: BTreeMap<String, Value> =
        serde_saphyr::from_str(&fs::read_to_string("locales/app.yml")?)?;
    let russian: BTreeMap<String, Value> =
        serde_saphyr::from_str(&fs::read_to_string("locales/ru.yml")?)?;
    ensure!(english.keys().eq(russian.keys()), "locale keys differ");
    let pattern = regex::Regex::new(r"%\{[A-Za-z0-9_]+\}")?;
    let placeholders = |text: &str| {
        let mut matches: Vec<_> = pattern
            .find_iter(text)
            .map(|m| m.as_str().to_owned())
            .collect();
        matches.sort_unstable();
        matches
    };
    for (key, value) in english.iter().filter(|(key, _)| *key != "_version") {
        let translation = russian[key]
            .as_str()
            .with_context(|| format!("invalid Russian translation for {key}"))?;
        let source = value["en"]
            .as_str()
            .with_context(|| format!("invalid English translation for {key}"))?;
        ensure!(
            !translation.trim().is_empty(),
            "empty translation for {key}"
        );
        ensure!(
            placeholders(source) == placeholders(translation),
            "placeholder mismatch for {key}"
        );
    }
    println!("Validated {} Russian translations", english.len() - 1);
    Ok(())
}

fn release_notes<'a>(changelog: &'a str, version: &str) -> Option<&'a str> {
    let mut body = None;
    for (offset, line) in changelog.split_inclusive('\n').scan(0, |offset, line| {
        let start = *offset;
        *offset += line.len();
        Some((start, line))
    }) {
        let Some(heading) = line
            .strip_prefix("##")
            .filter(|rest| rest.starts_with(char::is_whitespace))
        else {
            continue;
        };
        if let Some(start) = body {
            return Some(changelog[start..offset].trim()).filter(|notes| !notes.is_empty());
        }
        if heading.split_whitespace().next().map(|token| {
            let token = token.split_once("](").map_or(token, |(label, _)| label);
            token
                .trim_matches(['[', ']'])
                .trim_start_matches(['v', 'V'])
        }) == Some(version)
        {
            body = Some(offset + line.len());
        }
    }
    Some(changelog[body?..].trim()).filter(|notes| !notes.is_empty())
}

fn homebrew_cask(tag: &str, checksum: &str, download_url: &str) -> Result<String> {
    let tag_pattern = regex::Regex::new(r"^v([0-9]+\.[0-9]+\.[0-9]+(?:[-+][0-9A-Za-z.+-]+)?)$")?;
    let captures = tag_pattern
        .captures(tag)
        .context("expected a release tag such as v0.1.19")?;
    ensure!(
        checksum.len() == 64
            && checksum
                .bytes()
                .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)),
        "expected a lowercase SHA-256 checksum"
    );
    let url = url::Url::parse(download_url)?;
    ensure!(
        url.scheme() == "https" && url.username().is_empty() && url.password().is_none(),
        "expected an HTTPS URL without credentials"
    );
    let ruby_url = serde_json::to_string(url.as_str())?
        .replace("#{", "\\#{")
        .replace("#@", "\\#@")
        .replace("#$", "\\#$");
    let version = &captures[1];
    Ok(format!(
        r#"cask "michelle" do
  version "{version}"
  sha256 "{checksum}"

  url {ruby_url}
  name "Michelle"
  desc "Native macOS client for local coding agents"
  homepage "https://github.com/mishamyrt/michelle"

  depends_on arch: :arm64
  depends_on macos: :tahoe

  app "Michelle.app"

  postflight_steps do
    run "/usr/bin/xattr", args: ["-dr", "com.apple.quarantine", "{{{{appdir}}}}/Michelle.app"]
  end
end
"#
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notes_extract_only_the_requested_version() {
        let changelog = "## [1.2.3](https://example.com/v1.2.3) - 2026-01-01\n### Fixes\nText\n## v1.2.2\nOld\n";
        assert_eq!(release_notes(changelog, "1.2.3"), Some("### Fixes\nText"));
        assert_eq!(release_notes(changelog, "1.2.2"), Some("Old"));
        assert_eq!(release_notes(changelog, "1.0.0"), None);
    }

    #[test]
    fn cask_rejects_credentials_and_escapes_ruby_interpolation() {
        let hash = "a".repeat(64);
        assert!(homebrew_cask("v1.2.3", &hash, "https://a:b@example.com/").is_err());
        let cask = homebrew_cask("v1.2.3", &hash, "https://example.com/#@variable").unwrap();
        assert!(cask.contains(r#"\#@variable"#));
    }
}
