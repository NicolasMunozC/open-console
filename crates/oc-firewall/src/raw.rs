use crate::net::LanSubnet;
use crate::ports::{published_ports, tag, Proto};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RawKind {
    Nftables,
    Iptables,
}

impl RawKind {
    pub fn name(self) -> &'static str {
        match self {
            RawKind::Nftables => "nftables",
            RawKind::Iptables => "iptables",
        }
    }
}

pub fn nft_has_filtering_input(ruleset: &str) -> bool {
    let mut in_chain = false;
    let mut hook_input = false;
    let mut policy_drop = false;
    for line in ruleset.lines() {
        let trimmed = line.trim();
        if trimmed.contains("hook input")
            && (trimmed.contains("policy drop") || trimmed.contains("policy reject"))
        {
            return true;
        }
        if trimmed.starts_with("chain ") && trimmed.ends_with('{') {
            in_chain = true;
            hook_input = false;
            policy_drop = false;
        } else if in_chain {
            if trimmed.contains("hook input") {
                hook_input = true;
            }
            if trimmed.contains("policy drop") || trimmed.contains("policy reject") {
                policy_drop = true;
            }
            if trimmed == "}" {
                if hook_input && policy_drop {
                    return true;
                }
                in_chain = false;
            }
        }
    }
    false
}

pub fn iptables_has_filtering_input(output: &str) -> bool {
    for line in output.lines() {
        let tokens: Vec<&str> = line.split_whitespace().collect();
        if tokens.len() >= 3
            && tokens[0] == "-P"
            && tokens[1] == "INPUT"
            && (tokens[2].eq_ignore_ascii_case("DROP") || tokens[2].eq_ignore_ascii_case("REJECT"))
        {
            return true;
        }
    }
    false
}

pub fn unmanaged_message(kind: RawKind, console: u32, subnets: &[LanSubnet]) -> String {
    let rule_tag = tag(console);
    let Some(ports) = published_ports(console) else {
        return format!("invalid console number {console}");
    };
    let tcp: Vec<String> = ports
        .iter()
        .filter(|p| p.proto == Proto::Tcp)
        .map(|p| p.port.to_string())
        .collect();
    let udp: Vec<String> = ports
        .iter()
        .filter(|p| p.proto == Proto::Udp)
        .map(|p| p.port.to_string())
        .collect();
    let mut message = format!(
        "unmanaged {} firewall with a filtering input policy (policy drop detected); refusing to change it for console {console}\nadd equivalent rules yourself, for example:\n",
        kind.name()
    );
    for lan in subnets {
        let net = &lan.subnet;
        match kind {
            RawKind::Nftables => {
                message.push_str(&format!(
                    "  nft add rule inet filter input ip saddr {net} tcp dport {{ {} }} accept comment \"{rule_tag}\"\n",
                    tcp.join(", ")
                ));
                message.push_str(&format!(
                    "  nft add rule inet filter input ip saddr {net} udp dport {{ {} }} accept comment \"{rule_tag}\"\n",
                    udp.join(", ")
                ));
            }
            RawKind::Iptables => {
                message.push_str(&format!(
                    "  iptables -I INPUT -s {net} -p tcp -m multiport --dports {} -m comment --comment \"{rule_tag}\" -j ACCEPT\n",
                    tcp.join(",")
                ));
                message.push_str(&format!(
                    "  iptables -I INPUT -s {net} -p udp -m multiport --dports {} -m comment --comment \"{rule_tag}\" -j ACCEPT\n",
                    udp.join(",")
                ));
            }
        }
    }
    message.trim_end().to_string()
}
