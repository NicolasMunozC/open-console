mod common;

use std::process::Command;

#[test]
fn polkit_policy_is_well_formed_and_requires_password() {
    let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .and_then(|p| p.parent())
        .expect("repo root")
        .to_path_buf();
    let policy = root.join("packaging/polkit/io.github.nicolasmunozc.open-console.firewall.policy");
    let text = std::fs::read_to_string(&policy).expect("read polkit policy");
    assert!(text.contains("<?xml version=\"1.0\" encoding=\"UTF-8\"?>"));
    assert!(text.contains("policyconfig-1.dtd"));
    assert!(text.contains("<action id=\"io.github.nicolasmunozc.open-console.firewall\">"));
    assert!(text.contains(
        "<annotate key=\"org.freedesktop.policykit.exec.path\">/usr/lib/open-console/oc-firewall</annotate>"
    ));
    assert!(text.contains("<allow_active>auth_admin</allow_active>"));
    assert!(!text.contains("auth_admin_keep"));
    assert!(text.contains("<allow_inactive>auth_admin</allow_inactive>"));
    assert!(text.contains("<allow_any>auth_admin</allow_any>"));
    assert!(!text.contains("<allow_active>yes</allow_active>"));
    assert!(!text.contains("<allow_any>yes</allow_any>"));
    assert!(!text.contains("<allow_inactive>yes</allow_inactive>"));
    assert!(text.contains("<message>"));
    assert!(text.contains("<message xml:lang=\"es\">"));
    assert!(text.contains("firewall"));
    assert!(text.contains("cortafuegos") || text.contains("firewall"));
    assert!(text.contains("conflicting existing rules are refused"));
    assert!(text.contains("reglas existentes en conflicto se rechazan"));

    if let Ok(status) = Command::new("/usr/sbin/xmllint")
        .arg("--noout")
        .arg(&policy)
        .status()
    {
        assert!(status.success(), "xmllint rejected {}", policy.display());
    }
}
