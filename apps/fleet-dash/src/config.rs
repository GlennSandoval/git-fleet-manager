use std::{env, fs, io, num::NonZeroU32, path::PathBuf};

#[derive(Clone, Copy, Default, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum OpenLinks {
    #[default]
    Auto,
    Always,
    Never,
}

#[derive(Clone, Copy, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub(super) enum RexScope {
    All,
    Session,
}

#[derive(serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub difftastic: bool,
    pub render_markdown: bool,
    pub open_links: OpenLinks,
    pub rex_integration: bool,
    pub rex_scope: RexScope,
    pub auto_fetch: bool,
    pub fetch_interval_minutes: NonZeroU32,
}

impl Default for Config {
    fn default() -> Self {
        Self {
            difftastic: true,
            render_markdown: true,
            open_links: OpenLinks::Auto,
            rex_integration: true,
            rex_scope: RexScope::All,
            auto_fetch: true,
            fetch_interval_minutes: NonZeroU32::new(15).unwrap(),
        }
    }
}

pub(super) fn load() -> io::Result<Config> {
    let Some(home) = env::var_os("HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
    else {
        return Ok(Config::default());
    };
    let path = home.join(".config/fleet-dash/config.toml");
    let text = match fs::read_to_string(&path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(Config::default()),
        Err(err) => {
            return Err(io::Error::new(
                err.kind(),
                format!("{}: {err}", path.display()),
            ));
        }
    };
    toml::from_str(&text).map_err(|err| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{}: {err}", path.display()),
        )
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fetch_settings_require_a_boolean_and_positive_whole_minutes() {
        let defaults = toml::from_str::<Config>("difftastic = false").unwrap();
        assert!(defaults.auto_fetch);
        assert_eq!(defaults.fetch_interval_minutes.get(), 15);
        let custom =
            toml::from_str::<Config>("auto_fetch = false\nfetch_interval_minutes = 3").unwrap();
        assert!(!custom.auto_fetch);
        assert_eq!(custom.fetch_interval_minutes.get(), 3);
        assert!(toml::from_str::<Config>("auto_fetch = 0").is_err());
        for value in ["0", "-1", "0.5", "'5'"] {
            assert!(
                toml::from_str::<Config>(&format!("fetch_interval_minutes = {value}")).is_err()
            );
        }
    }

    #[test]
    fn rex_can_be_disabled_or_restricted_to_the_current_session() {
        let defaults = toml::from_str::<Config>("").unwrap();
        assert!(defaults.rex_integration);
        assert!(matches!(defaults.rex_scope, RexScope::All));
        let custom =
            toml::from_str::<Config>("rex_integration = false\nrex_scope = 'session'").unwrap();
        assert!(!custom.rex_integration);
        assert!(matches!(custom.rex_scope, RexScope::Session));
        assert!(toml::from_str::<Config>("rex_scope = 'global'").is_err());
        assert!(toml::from_str::<Config>("rex_integration = 'false'").is_err());
    }

    #[test]
    fn markdown_rendering_is_opt_out_and_requires_a_boolean() {
        assert!(toml::from_str::<Config>("").unwrap().render_markdown);
        assert!(toml::from_str::<Config>("render_markdown = 'false'").is_err());
    }

    #[test]
    fn difftastic_is_opt_out_and_requires_a_boolean() {
        assert!(toml::from_str::<Config>("").unwrap().difftastic);
        assert!(
            !toml::from_str::<Config>("difftastic = false")
                .unwrap()
                .difftastic
        );
        assert!(toml::from_str::<Config>("difftastic = 'false'").is_err());
        assert!(toml::from_str::<Config>("difftastik = false").is_err());
    }
}
