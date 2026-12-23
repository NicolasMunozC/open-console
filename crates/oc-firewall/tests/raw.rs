mod common;

use common::{assert_empty_log, log_contains, stderr, stdout, TestEnv};

const NFT_DROP: &str = "table inet filter {\n\tchain input {\n\t\ttype filter hook input priority filter; policy drop;\n\t}\n}\n";

fn base_ufw_active(env: &TestEnv) {
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
}

#[test]
fn raw_nftables_is_reported_with_rules_and_never_changed() {
    let env = TestEnv::new();
    env.install_fake("nft");
    env.install_fake("iptables");
    env.write_state("nft", NFT_DROP);
    env.write_state("iptables", "-P INPUT ACCEPT\n");

    for args in [&["open", "1"][..], &["close", "1"][..]] {
        env.clear_log("nft");
        env.clear_log("iptables");
        let out = env.run(args);
        assert_eq!(
            out.status.code(),
            Some(3),
            "args {args:?}\n{}",
            stderr(&out)
        );
        assert!(stdout(&out).is_empty());
        let err = stderr(&out);
        assert!(err.contains("unmanaged"), "{err}");
        assert!(err.contains("nftables"), "{err}");
        assert!(
            err.contains("policy drop") || err.contains("filtering input policy"),
            "{err}"
        );
        assert!(err.contains("open-console console 1"), "{err}");
        assert!(err.contains("192.168.1.0/24"), "{err}");
        assert!(
            err.contains("28984") && err.contains("28989") && err.contains("29010"),
            "{err}"
        );
        assert!(
            err.contains("28998")
                && err.contains("28999")
                && err.contains("29000")
                && err.contains("29002"),
            "{err}"
        );
        assert!(!err.contains("28990"), "web UI port suggested: {err}");
        let log = env.read_log("nft");
        assert!(log.lines().all(|line| line == "list\truleset"), "{log}");
        assert_empty_log(&env, "iptables");
        assert_eq!(env.read_state("nft"), NFT_DROP);
    }

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tnftables\nstate\tunmanaged\n"
    );
}

#[test]
fn raw_iptables_is_reported_with_rules_and_never_changed() {
    let env = TestEnv::new();
    env.install_fake("nft");
    env.install_fake("iptables");
    env.write_state("nft", "");
    env.write_state("iptables", "-P INPUT DROP\n-A INPUT -j LOG\n");

    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stdout(&out).is_empty());
    let err = stderr(&out);
    assert!(err.contains("unmanaged"), "{err}");
    assert!(err.contains("iptables"), "{err}");
    assert!(
        err.contains("policy drop") || err.contains("filtering input policy"),
        "{err}"
    );
    assert!(
        err.contains(
            "iptables -I INPUT -s 192.168.1.0/24 -p tcp -m multiport --dports 28984,28989,29010 -m comment --comment \"open-console console 1\" -j ACCEPT"
        ),
        "{err}"
    );
    assert!(
        err.contains(
            "iptables -I INPUT -s 192.168.1.0/24 -p udp -m multiport --dports 28998,28999,29000,29002 -m comment --comment \"open-console console 1\" -j ACCEPT"
        ),
        "{err}"
    );
    assert!(!err.contains("28990"), "{err}");
    let log = env.read_log("iptables");
    assert!(log.lines().all(|line| line == "-S\tINPUT"), "{log}");
    assert_eq!(
        env.read_state("iptables"),
        "-P INPUT DROP\n-A INPUT -j LOG\n"
    );

    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tiptables\nstate\tunmanaged\n"
    );
}

#[test]
fn no_firewall_succeeds_with_nothing_to_do() {
    let env = TestEnv::new();
    for args in [&["open", "1"][..], &["close", "1"][..]] {
        let out = env.run(args);
        assert_eq!(out.status.code(), Some(0), "{}", stderr(&out));
        assert_eq!(stdout(&out), "console 1: no firewall, nothing to do\n");
        assert!(stderr(&out).is_empty());
    }
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tnone\nstate\topen\n");
}

#[test]
fn inactive_policies_and_iptables_accept_are_not_a_filtering_firewall() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.install_fake("firewalld");
    env.install_fake("nft");
    env.install_fake("iptables");
    env.write_state("ufw", "inactive\n");
    env.write_state("firewalld", "inactive\ndefault\tpublic\nzones\tpublic\n");
    env.write_state("nft", "");
    env.write_state(
        "iptables",
        "-P INPUT ACCEPT\n-A INPUT -p tcp --dport 22 -j ACCEPT\n",
    );
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: no firewall, nothing to do\n");
    let ufw_log = env.read_log("ufw");
    assert!(ufw_log.lines().all(|line| line == "status"), "{ufw_log}");
    let fw_log = env.read_log("firewalld");
    assert!(fw_log.lines().all(|line| line == "--state"), "{fw_log}");
    let status = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&status), "console\t1\nbackend\tnone\nstate\topen\n");
}

#[test]
fn raw_drop_is_detected_when_managed_backends_are_installed_but_inactive() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "inactive\n");
    env.install_fake("firewalld");
    env.write_state("firewalld", "inactive\ndefault\tpublic\nzones\tpublic\n");
    env.install_fake("nft");
    env.write_state("nft", NFT_DROP);
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("nftables"));
    assert!(env.read_log("ufw").lines().all(|line| line == "status"));
    assert!(env
        .read_log("firewalld")
        .lines()
        .all(|line| line == "--state"));
}

#[test]
fn both_ufw_and_firewalld_active_is_a_refusal() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.install_fake("firewalld");
    env.write_state("firewalld", "active\ndefault\tpublic\nzones\tpublic\n");
    for args in [
        &["open", "1"][..],
        &["close", "1"][..],
        &["status", "1"][..],
    ] {
        env.clear_log("ufw");
        env.clear_log("firewalld");
        let out = env.run(args);
        assert_eq!(out.status.code(), Some(1), "args {args:?}");
        let err = stderr(&out);
        assert!(err.contains("both ufw and firewalld are active"), "{err}");
        assert!(stdout(&out).is_empty());
        let ulog = env.read_log("ufw");
        assert!(ulog.lines().all(|line| line == "status"), "{ulog}");
        let flog = env.read_log("firewalld");
        assert!(flog.lines().all(|line| line == "--state"), "{flog}");
        assert_eq!(env.read_state("ufw"), "active\n");
    }
}

#[test]
fn ufw_active_with_firewalld_installed_inactive_uses_only_ufw() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "active\n");
    env.install_fake("firewalld");
    env.write_state("firewalld", "inactive\ndefault\tpublic\nzones\tpublic\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: open (ufw, added 7, removed 0)\n");
    let flog = env.read_log("firewalld");
    assert!(flog.lines().all(|line| line == "--state"), "{flog}");
    assert!(log_contains(&env.read_log("ufw"), "allow"));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(stdout(&out), "console\t1\nbackend\tufw\nstate\topen\n");
}

#[test]
fn firewalld_active_with_ufw_installed_inactive_uses_only_firewalld() {
    let env = TestEnv::new();
    env.install_fake("ufw");
    env.write_state("ufw", "inactive\n");
    env.install_fake("firewalld");
    env.write_state("firewalld", "active\ndefault\tpublic\nzones\tpublic\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(
        stdout(&out),
        "console 1: open (firewalld, added 7, removed 0)\n"
    );
    let ulog = env.read_log("ufw");
    assert!(ulog.lines().all(|line| line == "status"), "{ulog}");
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tfirewalld\nstate\topen\n"
    );
}

#[test]
fn raw_firewall_query_failure_is_reported() {
    let env = TestEnv::new();
    env.install_fake("nft");
    env.write_state("nft", "");
    env.set_control("nft", "fail_list\n");
    let out = env.run(&["status", "1"]);
    assert_eq!(out.status.code(), Some(1));
    let err = stderr(&out);
    assert!(err.contains("nft"), "{err}");
    assert!(err.contains("simulated nft failure"), "{err}");
}

#[test]
fn inactive_ufw_alone_with_no_raw_firewall_is_none() {
    let env = TestEnv::new();
    base_ufw_active(&env);
    env.write_state("ufw", "inactive\n");
    let out = env.run_ok(&["open", "1"]);
    assert_eq!(stdout(&out), "console 1: no firewall, nothing to do\n");
}

const NFT_ACCEPT_WITH_DROP: &str = "table inet filter {\n\tchain input {\n\t\ttype filter hook input priority filter; policy accept;\n\t\ttcp dport 28984 drop\n\t}\n}\n";

#[test]
fn raw_nft_accept_policy_with_drop_or_reject_rule_is_unmanaged() {
    for ruleset in [
        NFT_ACCEPT_WITH_DROP.to_string(),
        NFT_ACCEPT_WITH_DROP.replace("drop", "reject"),
        "table inet filter {\n\tchain input {\n\t\ttype filter hook input priority filter; policy accept;\n\t\tjump deny_all\n\t}\n\tchain deny_all {\n\t\treject\n\t}\n}\n".to_string(),
    ] {
        let env = TestEnv::new();
        env.install_fake("nft");
        env.install_fake("iptables");
        env.write_state("nft", &ruleset);
        env.write_state("iptables", "-P INPUT ACCEPT\n");
        let out = env.run(&["open", "1"]);
        assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
        let err = stderr(&out);
        assert!(err.contains("unmanaged"), "{err}");
        assert!(err.contains("drop/reject"), "{err}");
        let out = env.run_ok(&["status", "1"]);
        assert_eq!(
            stdout(&out),
            "console\t1\nbackend\tnftables\nstate\tunmanaged\n"
        );
    }
}

#[test]
fn raw_iptables_accept_policy_with_drop_rule_is_unmanaged() {
    let env = TestEnv::new();
    env.install_fake("nft");
    env.install_fake("iptables");
    env.write_state("nft", "");
    env.write_state(
        "iptables",
        "-P INPUT ACCEPT\n-A INPUT -p tcp --dport 28984 -j DROP\n",
    );
    let out = env.run(&["open", "1"]);
    assert_eq!(out.status.code(), Some(3), "{}", stderr(&out));
    assert!(stderr(&out).contains("unmanaged"));
    let out = env.run_ok(&["status", "1"]);
    assert_eq!(
        stdout(&out),
        "console\t1\nbackend\tiptables\nstate\tunmanaged\n"
    );
}
