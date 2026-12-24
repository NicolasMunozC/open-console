use crate::config::{
    homes_nested, resolved_home, validate_profile_against_host, validate_profile_id,
    validate_profile_name, Config, Profile,
};
use crate::error::OcdError;
use crate::store::update_config;
use std::fs;
use std::io;
use std::path::Path;

pub struct AddedProfile {
    pub profile: Profile,
}

/// Validate a profile registration against the filesystem and the candidate
/// config, returning the profile entry without mutating `config`.
pub(crate) fn validate_profile_for_config(
    config: &Config,
    id: &str,
    name: &str,
    home: &Path,
) -> Result<Profile, OcdError> {
    validate_profile_id(id).map_err(OcdError::Failure)?;
    validate_profile_name(id, name).map_err(OcdError::Failure)?;
    if !home.is_absolute() {
        return Err(OcdError::failure(format!(
            "profile home must be an absolute path: '{}'",
            home.display()
        )));
    }
    match fs::metadata(home) {
        Ok(metadata) if metadata.is_dir() => {}
        Ok(_) => {
            return Err(OcdError::failure(format!(
                "profile home is not a directory: '{}'",
                home.display()
            )))
        }
        Err(err) if err.kind() == io::ErrorKind::NotFound => {
            return Err(OcdError::failure(format!(
                "profile home does not exist: '{}'",
                home.display()
            )))
        }
        Err(err) => {
            return Err(OcdError::failure(format!(
                "cannot access profile home '{}': {err}",
                home.display()
            )))
        }
    }
    let canonical = fs::canonicalize(home).map_err(|err| {
        OcdError::failure(format!(
            "cannot resolve profile home '{}': {err}",
            home.display()
        ))
    })?;
    if config.profiles.iter().any(|profile| profile.id == id) {
        return Err(OcdError::failure(format!("profile '{id}' already exists")));
    }
    for profile in &config.profiles {
        let existing = resolved_home(&profile.home);
        if existing == canonical {
            return Err(OcdError::failure(format!(
                "profile home '{}' is already used by profile '{}'",
                home.display(),
                profile.id
            )));
        }
        if homes_nested(&existing, &canonical) {
            return Err(OcdError::failure(format!(
                "profile home '{}' is nested with profile '{}' home '{}'",
                home.display(),
                profile.id,
                profile.home.display()
            )));
        }
    }
    validate_profile_against_host(config, id, home).map_err(OcdError::Failure)?;
    Ok(Profile {
        id: id.to_string(),
        name: name.to_string(),
        home: home.to_path_buf(),
        prepare: None,
    })
}

/// Register an existing directory as a profile, in place. Never copies,
/// moves or writes to the home directory.
pub fn add_profile(
    config_path: &Path,
    id: &str,
    name: &str,
    home: &Path,
) -> Result<AddedProfile, OcdError> {
    update_config(config_path, |config| {
        let profile = validate_profile_for_config(config, id, name, home)?;
        config.profiles.push(profile.clone());
        Ok(AddedProfile { profile })
    })
}
