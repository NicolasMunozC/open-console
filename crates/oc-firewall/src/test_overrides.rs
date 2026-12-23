//! Test-only environment overrides. Release builds compile them to None.

#[cfg(debug_assertions)]
pub fn var(name: &str) -> Option<String> {
    std::env::var(name).ok()
}

#[cfg(not(debug_assertions))]
pub fn var(name: &str) -> Option<String> {
    let _ = name;
    None
}

pub fn path(name: &str) -> Option<std::path::PathBuf> {
    var(name)
        .filter(|value| !value.is_empty())
        .map(std::path::PathBuf::from)
}
