use std::collections::{BTreeMap, BTreeSet};
use std::path::PathBuf;

use crate::backend::{run_checked, OpFailure, OpOutcome, RuleKey};
use crate::net::{validate_lan_subnet, LanSubnet, Subnet};
use crate::ports::{published_ports, Proto};
use crate::runner::{command_timeout, run_tool};

pub struct FirewalldBackend {
    pub tool: PathBuf,
}

struct RichRule {
    zone: String,
    permanent: bool,
    raw: String,
    key: RuleKey,
}

enum Inverse {
    Remove {
        zone: String,
        permanent: bool,
        raw: String,
    },
    Add {
        zone: String,
        permanent: bool,
        raw: String,
    },
}

fn rich_rule(key: &RuleKey) -> String {
    format!(
        "rule family=\"ipv4\" source address=\"{}\" port port=\"{}\" protocol=\"{}\" accept",
        key.subnet, key.port, key.proto
    )
}

fn valid_zone_name(zone: &str) -> bool {
    !zone.is_empty()
        && zone
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn run_args(tool: &std::path::Path, args: &[String], what: &str) -> Result<String, String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_checked(tool, &refs, what)
}

impl FirewalldBackend {
    fn get_zones(&self) -> Result<Vec<String>, String> {
        let out = run_checked(&self.tool, &["--get-zones"], "firewalld --get-zones")?;
        let zones: Vec<String> = out.split_whitespace().map(str::to_string).collect();
        if zones.is_empty() {
            return Err("firewall-cmd --get-zones returned no zones".into());
        }
        for zone in &zones {
            if !valid_zone_name(zone) {
                return Err(format!("invalid firewalld zone name '{zone}'"));
            }
        }
        Ok(zones)
    }

    fn get_default_zone(&self) -> Result<String, String> {
        let out = run_checked(
            &self.tool,
            &["--get-default-zone"],
            "firewalld --get-default-zone",
        )?;
        let zone = out.trim().to_string();
        if !valid_zone_name(&zone) {
            return Err(format!("invalid default firewalld zone '{zone}'"));
        }
        Ok(zone)
    }

    fn zone_of_interface(&self, iface: &str) -> Option<String> {
        if !valid_iface(iface) {
            return None;
        }
        let arg = format!("--get-zone-of-interface={iface}");
        let out = run_tool(&self.tool, &[&arg], command_timeout()).ok()?;
        if out.code != Some(0) {
            return None;
        }
        let zone = out.stdout.trim();
        if valid_zone_name(zone) {
            Some(zone.to_string())
        } else {
            None
        }
    }

    fn desired_by_zone(
        &self,
        console: u32,
        subnets: &[LanSubnet],
    ) -> Result<BTreeMap<String, BTreeSet<RuleKey>>, String> {
        let default = self.get_default_zone()?;
        let ports = published_ports(console).ok_or_else(|| "invalid console number".to_string())?;
        let mut by_zone: BTreeMap<String, BTreeSet<RuleKey>> = BTreeMap::new();
        for lan in subnets {
            let zone = match &lan.interface {
                Some(iface) => self
                    .zone_of_interface(iface)
                    .unwrap_or_else(|| default.clone()),
                None => default.clone(),
            };
            let entry = by_zone.entry(zone.clone()).or_default();
            for port in ports {
                entry.insert(RuleKey {
                    subnet: lan.subnet.to_string(),
                    port: port.port,
                    proto: port.proto,
                });
            }
        }
        Ok(by_zone)
    }

    fn list_rules(&self, console: u32) -> Result<Vec<RichRule>, String> {
        let zones = self.get_zones()?;
        let mut rules = Vec::new();
        for zone in zones {
            for permanent in [false, true] {
                let zone_arg = format!("--zone={zone}");
                let mut args = Vec::new();
                if permanent {
                    args.push("--permanent".to_string());
                }
                args.push(zone_arg);
                args.push("--list-rich-rules".to_string());
                let out = run_args(
                    &self.tool,
                    &args,
                    &format!(
                        "firewall-cmd list rich rules ({} zone '{zone}')",
                        if permanent { "permanent" } else { "runtime" }
                    ),
                )?;
                for line in out.lines() {
                    let raw = line.trim();
                    if raw.is_empty() {
                        continue;
                    }
                    if let Some(key) = parse_canonical_rich(raw, console) {
                        rules.push(RichRule {
                            zone: zone.clone(),
                            permanent,
                            raw: raw.to_string(),
                            key,
                        });
                    }
                }
            }
        }
        Ok(rules)
    }

    fn add_rule(&self, zone: &str, permanent: bool, raw: &str) -> Result<(), String> {
        let zone_arg = format!("--zone={zone}");
        let rule_arg = format!("--add-rich-rule={raw}");
        let args: Vec<&str> = if permanent {
            vec!["--permanent", &zone_arg, &rule_arg]
        } else {
            vec![&zone_arg, &rule_arg]
        };
        run_checked(
            &self.tool,
            &args,
            &format!(
                "firewall-cmd add rich rule ({} zone '{zone}')",
                if permanent { "permanent" } else { "runtime" }
            ),
        )
        .map(|_| ())
    }

    fn remove_rule(&self, zone: &str, permanent: bool, raw: &str) -> Result<(), String> {
        let zone_arg = format!("--zone={zone}");
        let rule_arg = format!("--remove-rich-rule={raw}");
        let args: Vec<&str> = if permanent {
            vec!["--permanent", &zone_arg, &rule_arg]
        } else {
            vec![&zone_arg, &rule_arg]
        };
        run_checked(
            &self.tool,
            &args,
            &format!(
                "firewall-cmd remove rich rule ({} zone '{zone}')",
                if permanent { "permanent" } else { "runtime" }
            ),
        )
        .map(|_| ())
    }

    fn rollback(&self, console: u32, inverses: &[Inverse], cause: &str) -> OpFailure {
        let mut failures = Vec::new();
        for inverse in inverses.iter().rev() {
            match inverse {
                Inverse::Remove {
                    zone,
                    permanent,
                    raw,
                } => {
                    if let Err(err) = self.remove_rule(zone, *permanent, raw) {
                        failures.push(format!(
                            "could not remove rule '{raw}' from zone '{zone}' ({}): {err}",
                            if *permanent { "permanent" } else { "runtime" }
                        ));
                    }
                }
                Inverse::Add {
                    zone,
                    permanent,
                    raw,
                } => {
                    if let Err(err) = self.add_rule(zone, *permanent, raw) {
                        failures.push(format!(
                            "could not restore rule '{raw}' to zone '{zone}' ({}): {err}",
                            if *permanent { "permanent" } else { "runtime" }
                        ));
                    }
                }
            }
        }
        if failures.is_empty() {
            OpFailure {
                code: 1,
                message: format!(
                    "failed to open console {console}: {cause}; rolled back (no changes remain)"
                ),
            }
        } else {
            OpFailure {
                code: 4,
                message: format!(
                    "failed to open console {console}: {cause}; rollback failed, partially applied rules remain: {}",
                    failures.join("; ")
                ),
            }
        }
    }

    pub fn open(&self, console: u32, subnets: &[LanSubnet]) -> Result<OpOutcome, OpFailure> {
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to open console {console}: {message}"),
        };
        let desired = self.desired_by_zone(console, subnets).map_err(fail)?;
        let _zones = self.get_zones().map_err(fail)?;
        let current = self.list_rules(console).map_err(fail)?;

        let mut stale: Vec<RichRule> = Vec::new();
        let mut present: BTreeSet<(String, bool, RuleKey)> = BTreeSet::new();
        for rule in current {
            let wanted = desired
                .get(&rule.zone)
                .is_some_and(|keys| keys.contains(&rule.key));
            if wanted {
                present.insert((rule.zone.clone(), rule.permanent, rule.key.clone()));
            } else {
                stale.push(rule);
            }
        }
        let mut missing: Vec<(String, bool, RuleKey)> = Vec::new();
        for (zone, keys) in &desired {
            for key in keys {
                for permanent in [true, false] {
                    let entry = (zone.clone(), permanent, key.clone());
                    if !present.contains(&entry) {
                        missing.push(entry);
                    }
                }
            }
        }
        if stale.is_empty() && missing.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
            });
        }

        stale.sort_by(|a, b| (&a.zone, &a.raw, a.permanent).cmp(&(&b.zone, &b.raw, b.permanent)));

        let mut inverses: Vec<Inverse> = Vec::new();
        let mut added_keys: BTreeSet<(String, RuleKey)> = BTreeSet::new();
        let mut removed_keys: BTreeSet<(String, RuleKey)> = BTreeSet::new();

        for rule in &stale {
            if let Err(err) = self.remove_rule(&rule.zone, rule.permanent, &rule.raw) {
                let cause = format!(
                    "cannot remove rule '{}' from zone '{}' ({}): {err}",
                    rule.raw,
                    rule.zone,
                    if rule.permanent {
                        "permanent"
                    } else {
                        "runtime"
                    }
                );
                return Err(self.rollback(console, &inverses, &cause));
            }
            removed_keys.insert((rule.zone.clone(), rule.key.clone()));
            inverses.push(Inverse::Add {
                zone: rule.zone.clone(),
                permanent: rule.permanent,
                raw: rule.raw.clone(),
            });
        }

        for (zone, permanent, key) in &missing {
            let raw = rich_rule(key);
            if let Err(err) = self.add_rule(zone, *permanent, &raw) {
                let cause = format!(
                    "cannot add rule '{raw}' to zone '{zone}' ({}): {err}",
                    if *permanent { "permanent" } else { "runtime" }
                );
                return Err(self.rollback(console, &inverses, &cause));
            }
            added_keys.insert((zone.clone(), key.clone()));
            inverses.push(Inverse::Remove {
                zone: zone.clone(),
                permanent: *permanent,
                raw,
            });
        }

        Ok(OpOutcome {
            added: added_keys.len(),
            removed: removed_keys.len(),
        })
    }

    pub fn close(&self, console: u32) -> Result<OpOutcome, OpFailure> {
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to close console {console}: {message}"),
        };
        let current = self.list_rules(console).map_err(fail)?;
        if current.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
            });
        }
        let mut groups: BTreeMap<(String, RuleKey), Vec<RichRule>> = BTreeMap::new();
        for rule in current {
            groups
                .entry((rule.zone.clone(), rule.key.clone()))
                .or_default()
                .push(rule);
        }
        let mut removed = 0usize;
        let mut failures = Vec::new();
        for ((zone, _key), rules) in groups {
            let mut group_failed = false;
            for rule in rules {
                if let Err(err) = self.remove_rule(&zone, rule.permanent, &rule.raw) {
                    group_failed = true;
                    failures.push(format!(
                        "could not remove rule '{}' from zone '{zone}' ({}): {err}",
                        rule.raw,
                        if rule.permanent {
                            "permanent"
                        } else {
                            "runtime"
                        }
                    ));
                }
            }
            if !group_failed {
                removed += 1;
            }
        }
        if failures.is_empty() {
            Ok(OpOutcome { added: 0, removed })
        } else if removed > 0 {
            Err(OpFailure {
                code: 4,
                message: format!(
                    "partially closed console {console}: removed {removed} rule(s), failed {}: {}",
                    failures.len(),
                    failures.join("; ")
                ),
            })
        } else {
            Err(OpFailure {
                code: 1,
                message: format!("failed to close console {console}: {}", failures.join("; ")),
            })
        }
    }

    pub fn status(&self, console: u32, subnets: &[LanSubnet]) -> Result<&'static str, String> {
        let desired = self.desired_by_zone(console, subnets)?;
        let _zones = self.get_zones()?;
        let current = self.list_rules(console)?;
        if current.is_empty() {
            return Ok("closed");
        }
        let mut expected: BTreeSet<(String, bool, RuleKey)> = BTreeSet::new();
        for (zone, keys) in &desired {
            for key in keys {
                expected.insert((zone.clone(), true, key.clone()));
                expected.insert((zone.clone(), false, key.clone()));
            }
        }
        let actual: BTreeSet<(String, bool, RuleKey)> = current
            .iter()
            .map(|rule| (rule.zone.clone(), rule.permanent, rule.key.clone()))
            .collect();
        if actual == expected && current.len() == expected.len() {
            Ok("open")
        } else {
            Ok("partial")
        }
    }
}

fn valid_iface(iface: &str) -> bool {
    !iface.is_empty()
        && iface
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
}

fn strip_quotes(value: &str) -> &str {
    if value.len() >= 2 && value.starts_with('"') && value.ends_with('"') {
        &value[1..value.len() - 1]
    } else {
        value
    }
}

fn parse_kv(token: &str) -> Option<(&str, &str)> {
    let (key, value) = token.split_once('=')?;
    Some((key, strip_quotes(value)))
}

/// Recognize only the simple canonical rule this helper generates:
/// `rule family="ipv4" source address="<private subnet>" port port="<p>"
/// protocol="<tcp|udp>" accept`. Any extra feature (log, limit, reject, ...)
/// makes it a user rule that the helper never deletes.
fn parse_canonical_rich(raw: &str, console: u32) -> Option<RuleKey> {
    let tokens: Vec<&str> = raw.split_whitespace().collect();
    if tokens.first() != Some(&"rule") {
        return None;
    }
    let ports = published_ports(console)?;
    let mut family: Option<&str> = None;
    let mut source: Option<Subnet> = None;
    let mut port: Option<u16> = None;
    let mut proto: Option<Proto> = None;
    let mut accept = false;
    let mut i = 1usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if tok == "source" {
            if source.is_some() || i + 1 >= tokens.len() {
                return None;
            }
            let (key, value) = parse_kv(tokens[i + 1])?;
            if key != "address" {
                return None;
            }
            let subnet = Subnet::parse(value).ok()?;
            validate_lan_subnet(subnet).ok()?;
            source = Some(subnet);
            i += 2;
        } else if tok == "port" {
            if port.is_some() || i + 1 >= tokens.len() {
                return None;
            }
            let (key, value) = parse_kv(tokens[i + 1])?;
            if key != "port" {
                return None;
            }
            port = Some(value.parse::<u16>().ok()?);
            i += 2;
        } else if tok == "accept" {
            if accept {
                return None;
            }
            accept = true;
            i += 1;
        } else if let Some((key, value)) = parse_kv(tok) {
            match key {
                "family" => {
                    if family.is_some() || value != "ipv4" {
                        return None;
                    }
                    family = Some(value);
                }
                "protocol" => {
                    if proto.is_some() {
                        return None;
                    }
                    proto = Some(Proto::parse(value)?);
                }
                _ => return None,
            }
            i += 1;
        } else {
            return None;
        }
    }
    let (Some("ipv4"), Some(subnet), Some(port), Some(proto), true) =
        (family, source, port, proto, accept)
    else {
        return None;
    };
    if !ports.iter().any(|p| p.port == port && p.proto == proto) {
        return None;
    }
    Some(RuleKey {
        subnet: subnet.to_string(),
        port,
        proto,
    })
}
