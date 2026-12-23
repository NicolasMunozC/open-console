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

struct NftChain {
    input: bool,
    drops: bool,
    jumps: Vec<String>,
}

fn nft_line_drops(trimmed: &str) -> bool {
    let stripped = match trimmed.find('#') {
        Some(idx) => &trimmed[..idx],
        None => trimmed,
    };
    stripped
        .split_whitespace()
        .any(|tok| tok == "drop" || tok == "reject")
}

pub fn nft_has_filtering_input(ruleset: &str) -> bool {
    let mut chains: Vec<(String, NftChain)> = Vec::new();
    let mut current: Option<(String, NftChain)> = None;
    for line in ruleset.lines() {
        let trimmed = line.trim();
        if current.is_none() {
            if let Some(name) = trimmed
                .strip_prefix("chain ")
                .and_then(|rest| rest.strip_suffix('{'))
                .map(str::trim)
            {
                current = Some((
                    name.to_string(),
                    NftChain {
                        input: false,
                        drops: false,
                        jumps: Vec::new(),
                    },
                ));
            }
            continue;
        }
        let (name, chain) = current.as_mut().expect("chain");
        if trimmed == "}" {
            let (name, chain) = current.take().expect("chain");
            chains.push((name, chain));
            continue;
        }
        if trimmed.contains("hook input") {
            chain.input = true;
        }
        if trimmed.contains("policy drop")
            || trimmed.contains("policy reject")
            || nft_line_drops(trimmed)
        {
            chain.drops = true;
        }
        let tokens: Vec<&str> = trimmed.split_whitespace().collect();
        for pair in tokens.windows(2) {
            if (pair[0] == "jump" || pair[0] == "goto") && pair[1] != "{" {
                chain.jumps.push(pair[1].to_string());
            }
        }
        let _ = name;
    }
    fn chain_drops(name: &str, chains: &[(String, NftChain)], seen: &mut Vec<String>) -> bool {
        if seen.iter().any(|entry| entry == name) {
            return false;
        }
        seen.push(name.to_string());
        let Some((_, chain)) = chains.iter().find(|(chain_name, _)| chain_name == name) else {
            return false;
        };
        if chain.drops {
            return true;
        }
        chain
            .jumps
            .iter()
            .any(|target| chain_drops(target, chains, seen))
    }
    chains
        .iter()
        .filter(|(_, chain)| chain.input)
        .any(|(name, _)| chain_drops(name, &chains, &mut Vec::new()))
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
        if tokens.first() == Some(&"-A") && tokens.get(1) == Some(&"INPUT") {
            let mut jump = None;
            for pair in tokens.windows(2) {
                if pair[0] == "-j" || pair[0] == "-g" {
                    jump = Some(pair[1]);
                }
            }
            if matches!(
                jump,
                Some("DROP") | Some("REJECT") | Some("drop") | Some("reject")
            ) {
                return true;
            }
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
        "unmanaged {} firewall with a filtering input policy or drop/reject rule detected; refusing to change it for console {console}\nadd equivalent rules yourself, for example:\n",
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
