use crate::config::{validate_profile_id, validate_profile_name, Profile};
use crate::error::OcdError;
use crate::store::update_config;
use std::fs;
use std::io;
use std::path::Path;

pub struct AddedProfile {
    pub profile: Profile,
    pub became_owner: bool,
}

/// Register an existing directory as a profile, in place. Never copies,
/// moves or writes to the home directory. The first profile becomes the
/// library owner and stays the owner.
pub fn add_profile(
    config_path: &Path,
    id: &str,
    name: &str,
    home: &Path,
) -> Result<AddedProfile, OcdError> {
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

    update_config(config_path, |config| {
        if config.profiles.iter().any(|profile| profile.id == id) {
            return Err(OcdError::failure(format!("profile '{id}' already exists")));
        }
        for profile in &config.profiles {
            let existing = fs::canonicalize(&profile.home).unwrap_or_else(|_| profile.home.clone());
            if existing == canonical {
                return Err(OcdError::failure(format!(
                    "profile home '{}' is already used by profile '{}'",
                    home.display(),
                    profile.id
                )));
            }
        }
        let became_owner = config.profiles.is_empty();
        let profile = Profile {
            id: id.to_string(),
            name: name.to_string(),
            home: home.to_path_buf(),
        };
        config.profiles.push(profile.clone());
        if became_owner {
            config.owner = Some(id.to_string());
        }
        Ok(AddedProfile {
            profile,
            became_owner,
        })
    })
}
