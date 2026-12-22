//! Environment overrides used by tests and development builds only.
//!
//! Release builds ignore all of them: the functions compile to `None`.

#[cfg(debug_assertions)]
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(not(debug_assertions))]
pub fn var(name: &str) -> Option<String> {
    let _ = name;
    None
}

pub fn nonempty(name: &str) -> Option<String> {
    var(name).filter(|value| !value.is_empty())
}

pub fn path(name: &str) -> Option<std::path::PathBuf> {
    nonempty(name).map(std::path::PathBuf::from)
}
