use std::{env, fs, io, path::PathBuf};

#[derive(serde::Deserialize)]
#[serde(default, deny_unknown_fields)]
pub(super) struct Config {
    pub difftastic: bool,
}

impl Default for Config {
    fn default() -> Self {
        Self { difftastic: true }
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
