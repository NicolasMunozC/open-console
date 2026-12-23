use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::backend::{expected_keys, run_checked, OpFailure, OpOutcome, RuleKey};
use crate::net::{validate_lan_subnet, LanSubnet, Subnet};
use crate::ports::{published_ports, tag, Proto};

type OwnedSet = BTreeSet<(bool, RuleKey)>;

pub struct FirewalldBackend {
    pub tool: PathBuf,
}

#[derive(Clone, Debug)]
struct DirectRule {
    permanent: bool,
    tokens: Vec<String>,
    raw: String,
}

#[derive(Clone, Debug)]
struct RichRule {
    raw: String,
}

fn run_args(tool: &std::path::Path, args: &[String], what: &str) -> Result<String, String> {
    let refs: Vec<&str> = args.iter().map(String::as_str).collect();
    run_checked(tool, &refs, what)
}

fn valid_zone_name(zone: &str) -> bool {
    !zone.is_empty()
        && zone
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.')
}

fn split_shell(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut chars = line.chars().peekable();
    let mut in_token = false;
    let mut single = false;
    let mut double = false;
    while let Some(ch) = chars.next() {
        if single {
            if ch == '\'' {
                single = false;
            } else {
                current.push(ch);
            }
            continue;
        }
        if double {
            if ch == '"' {
                double = false;
            } else if ch == '\\' {
                if let Some(next) = chars.next() {
                    current.push(next);
                }
            } else {
                current.push(ch);
            }
            continue;
        }
        match ch {
            '\'' => {
                single = true;
                in_token = true;
            }
            '"' => {
                double = true;
                in_token = true;
            }
            '\\' => {
                if let Some(next) = chars.next() {
                    current.push(next);
                    in_token = true;
                }
            }
            c if c.is_whitespace() => {
                if in_token {
                    out.push(std::mem::take(&mut current));
                    in_token = false;
                }
            }
            c => {
                current.push(c);
                in_token = true;
            }
        }
    }
    if in_token {
        out.push(current);
    }
    out
}

fn canonical_direct_tokens(key: &RuleKey, rule_tag: &str) -> Vec<String> {
    vec![
        "ipv4".to_string(),
        "filter".to_string(),
        "INPUT".to_string(),
        "0".to_string(),
        "-s".to_string(),
        key.subnet.clone(),
        "-p".to_string(),
        key.proto.as_str().to_string(),
        "--dport".to_string(),
        key.port.to_string(),
        "-m".to_string(),
        "comment".to_string(),
        "--comment".to_string(),
        rule_tag.to_string(),
        "-j".to_string(),
        "ACCEPT".to_string(),
    ]
}

fn published_set(console: u32) -> BTreeSet<(u16, Proto)> {
    published_ports(console)
        .map(|ports| ports.into_iter().map(|p| (p.port, p.proto)).collect())
        .unwrap_or_default()
}

fn direct_is_ours(rule: &DirectRule, console: u32, wanted_tag: &str) -> Option<RuleKey> {
    let tokens = &rule.tokens;
    if tokens.len() != 16 {
        return None;
    }
    if tokens[0] != "ipv4"
        || tokens[1] != "filter"
        || tokens[2] != "INPUT"
        || tokens[3] != "0"
        || tokens[4] != "-s"
        || tokens[6] != "-p"
        || tokens[8] != "--dport"
        || tokens[10] != "-m"
        || tokens[11] != "comment"
        || tokens[12] != "--comment"
        || tokens[13] != wanted_tag
        || tokens[14] != "-j"
        || tokens[15] != "ACCEPT"
    {
        return None;
    }
    let subnet = Subnet::parse(&tokens[5]).ok()?;
    if validate_lan_subnet(subnet).is_err() {
        return None;
    }
    let proto = Proto::parse(&tokens[7])?;
    let port = tokens[9].parse::<u16>().ok()?;
    if !published_set(console).contains(&(port, proto)) {
        return None;
    }
    Some(RuleKey {
        subnet: subnet.to_string(),
        port,
        proto,
    })
}

fn direct_has_our_tag(rule: &DirectRule, wanted_tag: &str) -> bool {
    rule.tokens
        .windows(2)
        .any(|pair| pair[0] == "--comment" && pair[1] == wanted_tag)
}

fn token_value<'a>(tokens: &'a [String], names: &[&str]) -> Option<&'a str> {
    for pair in tokens.windows(2) {
        if names.contains(&pair[0].as_str()) {
            return Some(pair[1].as_str());
        }
    }
    None
}

fn rich_blocking(rule: &RichRule, key: &RuleKey) -> bool {
    let tokens: Vec<&str> = rule.raw.split_whitespace().collect();
    if tokens.first() != Some(&"rule") {
        return false;
    }
    let Some(last) = tokens.last() else {
        return false;
    };
    if *last != "drop" && *last != "reject" {
        return false;
    }
    let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
        return false;
    };
    let mut family = None;
    let mut source: Option<Subnet> = None;
    let mut port: Option<u16> = None;
    let mut proto: Option<Proto> = None;
    let mut i = 0usize;
    while i < tokens.len() {
        let tok = tokens[i];
        if let Some(value) = tok.strip_prefix("family=") {
            family = Some(value.trim_matches('"').to_string());
        } else if tok == "source" && i + 1 < tokens.len() {
            if let Some(value) = tokens[i + 1].strip_prefix("address=") {
                let value = value.trim_matches('"');
                if let Ok(parsed) = Subnet::parse(value) {
                    source = Some(parsed);
                } else if let Ok(ip) = value.parse() {
                    source = Some(Subnet {
                        network: ip,
                        prefix: 32,
                    });
                } else {
                    return false;
                }
            }
            i += 1;
        } else if tok == "port" && i + 1 < tokens.len() {
            if let Some(value) = tokens[i + 1].strip_prefix("port=") {
                port = value.trim_matches('"').parse::<u16>().ok();
            }
            i += 1;
        } else if let Some(value) = tok.strip_prefix("protocol=") {
            proto = Proto::parse(value.trim_matches('"'));
        }
        i += 1;
    }
    if family.as_deref().is_some_and(|family| family != "ipv4") {
        return false;
    }
    if let Some(source) = source {
        if !subnet_covers(source, subnet) {
            return false;
        }
    }
    if let Some(port) = port {
        if port != key.port {
            return false;
        }
    }
    if let Some(proto) = proto {
        if proto != key.proto {
            return false;
        }
    }
    true
}

fn subnet_covers(outer: Subnet, inner: Subnet) -> bool {
    if outer.prefix > inner.prefix {
        return false;
    }
    let mask = if outer.prefix == 0 {
        0
    } else {
        u32::MAX << (32 - u32::from(outer.prefix))
    };
    (u32::from(inner.network) & mask) == u32::from(outer.network)
}

fn direct_blocking(rule: &DirectRule, key: &RuleKey) -> bool {
    let tokens = &rule.tokens;
    if tokens.first().map(String::as_str) != Some("ipv4")
        || tokens.get(1).map(String::as_str) != Some("filter")
        || tokens.get(2).map(String::as_str) != Some("INPUT")
    {
        return false;
    }
    let jump = token_value(tokens, &["-j", "--jump", "-g", "--goto"]);
    if !matches!(
        jump,
        Some("DROP") | Some("REJECT") | Some("drop") | Some("reject")
    ) {
        return false;
    }
    let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
        return false;
    };
    if let Some(source) = token_value(tokens, &["-s", "--source"]) {
        let source = if let Ok(parsed) = Subnet::parse(source) {
            parsed
        } else if let Ok(ip) = source.parse() {
            Subnet {
                network: ip,
                prefix: 32,
            }
        } else {
            return false;
        };
        if !subnet_covers(source, subnet) {
            return false;
        }
    }
    if let Some(proto) = token_value(tokens, &["-p", "--protocol"]) {
        if Proto::parse(proto) != Some(key.proto) {
            return false;
        }
    }
    let mut dest_port = None;
    let mut i = 0usize;
    while i < tokens.len() {
        if (tokens[i] == "--dport" || tokens[i] == "--destination-port" || tokens[i] == "--dports")
            && i + 1 < tokens.len()
        {
            let value = &tokens[i + 1];
            if let Ok(port) = value.parse::<u16>() {
                dest_port = Some(port);
            } else {
                let ports: Vec<u16> = value
                    .split(',')
                    .filter_map(|part| part.parse::<u16>().ok())
                    .collect();
                if !ports.contains(&key.port) {
                    return false;
                }
            }
            i += 1;
        }
        i += 1;
    }
    if let Some(dest_port) = dest_port {
        if dest_port != key.port {
            return false;
        }
    }
    true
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

    fn list_direct(&self) -> Result<Vec<DirectRule>, String> {
        let mut rules = Vec::new();
        for permanent in [false, true] {
            let mut args: Vec<String> = Vec::new();
            if permanent {
                args.push("--permanent".to_string());
            }
            args.push("--direct".to_string());
            args.push("--get-all-rules".to_string());
            let out = run_args(
                &self.tool,
                &args,
                &format!(
                    "firewall-cmd --direct --get-all-rules ({} mode)",
                    if permanent { "permanent" } else { "runtime" }
                ),
            )?;
            for line in out.lines() {
                let raw = line.trim();
                if raw.is_empty() {
                    continue;
                }
                let tokens = split_shell(raw);
                if tokens.is_empty() {
                    continue;
                }
                rules.push(DirectRule {
                    permanent,
                    tokens,
                    raw: raw.to_string(),
                });
            }
        }
        Ok(rules)
    }

    fn list_rich(&self) -> Result<Vec<RichRule>, String> {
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
                    rules.push(RichRule {
                        raw: raw.to_string(),
                    });
                }
            }
        }
        Ok(rules)
    }

    fn add_direct(&self, permanent: bool, tokens: &[String]) -> Result<(), String> {
        let mut args: Vec<String> = Vec::new();
        if permanent {
            args.push("--permanent".to_string());
        }
        args.push("--direct".to_string());
        args.push("--add-rule".to_string());
        args.extend(tokens.iter().cloned());
        run_args(
            &self.tool,
            &args,
            &format!(
                "firewall-cmd --direct --add-rule ({} mode)",
                if permanent { "permanent" } else { "runtime" }
            ),
        )
        .map(|_| ())
    }

    fn remove_direct(&self, permanent: bool, tokens: &[String]) -> Result<(), String> {
        let mut args: Vec<String> = Vec::new();
        if permanent {
            args.push("--permanent".to_string());
        }
        args.push("--direct".to_string());
        args.push("--remove-rule".to_string());
        args.extend(tokens.iter().cloned());
        run_args(
            &self.tool,
            &args,
            &format!(
                "firewall-cmd --direct --remove-rule ({} mode)",
                if permanent { "permanent" } else { "runtime" }
            ),
        )
        .map(|_| ())
    }

    fn observed_ours(
        &self,
        console: u32,
        rule_tag: &str,
    ) -> Result<(Vec<DirectRule>, OwnedSet), String> {
        let rules = self.list_direct()?;
        let mut ours = BTreeSet::new();
        for rule in &rules {
            if let Some(key) = direct_is_ours(rule, console, rule_tag) {
                ours.insert((rule.permanent, key));
            }
        }
        Ok((rules, ours))
    }

    fn verify_entry_present(
        &self,
        console: u32,
        rule_tag: &str,
        permanent: bool,
        key: &RuleKey,
    ) -> Result<(), String> {
        let (_, ours) = self.observed_ours(console, rule_tag)?;
        if !ours.contains(&(permanent, key.clone())) {
            return Err(format!(
                "firewalld {} rule for {} was not observed after add",
                if permanent { "permanent" } else { "runtime" },
                key.port
            ));
        }
        Ok(())
    }

    fn verify_entry_absent(
        &self,
        console: u32,
        rule_tag: &str,
        permanent: bool,
        key: &RuleKey,
    ) -> Result<(), String> {
        let (_, ours) = self.observed_ours(console, rule_tag)?;
        if ours.contains(&(permanent, key.clone())) {
            return Err(format!(
                "firewalld {} rule for {} was not observed removed",
                if permanent { "permanent" } else { "runtime" },
                key.port
            ));
        }
        Ok(())
    }

    fn blocking_messages(
        &self,
        console: u32,
        rule_tag: &str,
        keys: &BTreeSet<RuleKey>,
    ) -> Result<Vec<String>, String> {
        let direct = self.list_direct()?;
        let rich = self.list_rich()?;
        let mut conflicts = Vec::new();
        for key in keys {
            for rule in &direct {
                if direct_is_ours(rule, console, rule_tag).is_some() {
                    continue;
                }
                if direct_blocking(rule, key) {
                    conflicts.push(format!("conflict with a user rule: {}", rule.raw));
                }
            }
            for rule in &rich {
                if rich_blocking(rule, key) {
                    conflicts.push(format!("conflict with a user rule: {}", rule.raw));
                }
            }
        }
        conflicts.sort();
        conflicts.dedup();
        Ok(conflicts)
    }

    #[allow(clippy::too_many_arguments)]
    fn rollback(
        &self,
        console: u32,
        rule_tag: &str,
        initial_ours: &OwnedSet,
        applied_adds: &[(bool, RuleKey)],
        applied_removes: &[(bool, RuleKey)],
        cause: &str,
    ) -> OpFailure {
        let mut failures = Vec::new();
        for (permanent, key) in applied_adds.iter().rev() {
            let tokens = canonical_direct_tokens(key, rule_tag);
            if let Err(err) = self.remove_direct(*permanent, &tokens) {
                failures.push(format!(
                    "could not remove rule for {} ({}): {err}",
                    key.port,
                    if *permanent { "permanent" } else { "runtime" }
                ));
            }
        }
        for (permanent, key) in applied_removes.iter().rev() {
            let tokens = canonical_direct_tokens(key, rule_tag);
            if let Err(err) = self.add_direct(*permanent, &tokens) {
                failures.push(format!(
                    "could not restore rule for {} ({}): {err}",
                    key.port,
                    if *permanent { "permanent" } else { "runtime" }
                ));
            }
        }
        match self.observed_ours(console, rule_tag) {
            Ok((_, final_ours)) => {
                if final_ours == *initial_ours {
                    OpFailure {
                        code: 1,
                        message: format!(
                            "failed to open console {console}: {cause}; rolled back (no changes remain)"
                        ),
                    }
                } else {
                    let mut diff = Vec::new();
                    let missing: Vec<String> = initial_ours
                        .difference(&final_ours)
                        .map(|(perm, key)| {
                            format!(
                                "{}{}:{}/{}",
                                if *perm { "permanent " } else { "runtime " },
                                key.subnet,
                                key.port,
                                key.proto
                            )
                        })
                        .collect();
                    let extra: Vec<String> = final_ours
                        .difference(initial_ours)
                        .map(|(perm, key)| {
                            format!(
                                "{}{}:{}/{}",
                                if *perm { "permanent " } else { "runtime " },
                                key.subnet,
                                key.port,
                                key.proto
                            )
                        })
                        .collect();
                    if !missing.is_empty() {
                        diff.push(format!("missing rules: {}", missing.join(", ")));
                    }
                    if !extra.is_empty() {
                        diff.push(format!("extra rules: {}", extra.join(", ")));
                    }
                    if !failures.is_empty() {
                        diff.push(failures.join("; "));
                    }
                    OpFailure {
                        code: 4,
                        message: format!(
                            "failed to open console {console}: {cause}; rollback failed, partially applied rules remain (observed: {})",
                            diff.join("; ")
                        ),
                    }
                }
            }
            Err(err) => OpFailure {
                code: 4,
                message: format!(
                    "failed to open console {console}: {cause}; rollback could not be verified (observed state unavailable: {err}){}",
                    if failures.is_empty() {
                        String::new()
                    } else {
                        format!("; {}", failures.join("; "))
                    }
                ),
            },
        }
    }

    pub fn open(&self, console: u32, subnets: &[LanSubnet]) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to open console {console}: {message}"),
        };
        let _ = self.get_default_zone().map_err(fail)?;
        let expected = expected_keys(console, subnets);
        let conflicts = self
            .blocking_messages(console, &rule_tag, &expected)
            .map_err(fail)?;
        if !conflicts.is_empty() {
            return Err(OpFailure {
                code: 5,
                message: format!("failed to open console {console}: {}", conflicts.join("; ")),
            });
        }
        let (_, initial_ours) = self.observed_ours(console, &rule_tag).map_err(fail)?;
        let mut stale: Vec<(bool, RuleKey)> = Vec::new();
        let mut missing: Vec<(bool, RuleKey)> = Vec::new();
        for (permanent, key) in &initial_ours {
            if !expected.contains(key) {
                stale.push((*permanent, key.clone()));
            }
        }
        for key in &expected {
            for permanent in [true, false] {
                if !initial_ours.contains(&(permanent, key.clone())) {
                    missing.push((permanent, key.clone()));
                }
            }
        }
        if stale.is_empty() && missing.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: 0,
            });
        }
        let stale_keys: BTreeSet<RuleKey> = stale.iter().map(|(_, key)| key.clone()).collect();
        let missing_keys: BTreeSet<RuleKey> = missing.iter().map(|(_, key)| key.clone()).collect();
        let mut applied_adds: Vec<(bool, RuleKey)> = Vec::new();
        let mut applied_removes: Vec<(bool, RuleKey)> = Vec::new();

        stale.sort_by(|a, b| (a.0, &a.1).cmp(&(b.0, &b.1)));
        for (permanent, key) in &stale {
            let tokens = canonical_direct_tokens(key, &rule_tag);
            if let Err(err) = self.remove_direct(*permanent, &tokens) {
                let cause = format!(
                    "cannot remove stale {} rule for {}: {err}",
                    if *permanent { "permanent" } else { "runtime" },
                    key.port
                );
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_removes.push((*permanent, key.clone()));
            if let Err(err) = self.verify_entry_absent(console, &rule_tag, *permanent, key) {
                let cause = format!(
                    "cannot remove stale {} rule for {}: {err}",
                    if *permanent { "permanent" } else { "runtime" },
                    key.port
                );
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        }

        for (permanent, key) in &missing {
            let tokens = canonical_direct_tokens(key, &rule_tag);
            if let Err(err) = self.add_direct(*permanent, &tokens) {
                let cause = format!(
                    "cannot add {} rule for {}: {err}",
                    if *permanent { "permanent" } else { "runtime" },
                    key.port
                );
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_adds.push((*permanent, key.clone()));
            if let Err(err) = self.verify_entry_present(console, &rule_tag, *permanent, key) {
                let cause = format!(
                    "cannot add {} rule for {}: {err}",
                    if *permanent { "permanent" } else { "runtime" },
                    key.port
                );
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        }

        let conflicts = self
            .blocking_messages(console, &rule_tag, &expected)
            .map_err(fail)?;
        if !conflicts.is_empty() {
            let cause = conflicts.join("; ");
            return Err(self.rollback(
                console,
                &rule_tag,
                &initial_ours,
                &applied_adds,
                &applied_removes,
                &cause,
            ));
        }
        let (_, final_ours) = self.observed_ours(console, &rule_tag).map_err(|err| {
            self.rollback(
                console,
                &rule_tag,
                &initial_ours,
                &applied_adds,
                &applied_removes,
                &format!("cannot verify final state: {err}"),
            )
        })?;
        let mut complete = true;
        for key in &expected {
            for permanent in [true, false] {
                if !final_ours.contains(&(permanent, key.clone())) {
                    complete = false;
                }
            }
        }
        if !complete || final_ours.iter().any(|(_, key)| !expected.contains(key)) {
            let cause = "final firewalld state does not match the expected rules".to_string();
            return Err(self.rollback(
                console,
                &rule_tag,
                &initial_ours,
                &applied_adds,
                &applied_removes,
                &cause,
            ));
        }
        let added_observed = missing_keys
            .iter()
            .filter(|key| {
                final_ours.contains(&(true, (*key).clone()))
                    || final_ours.contains(&(false, (*key).clone()))
            })
            .count();
        let removed_observed = stale_keys
            .iter()
            .filter(|key| {
                !final_ours.contains(&(true, (*key).clone()))
                    && !final_ours.contains(&(false, (*key).clone()))
            })
            .count();
        Ok(OpOutcome {
            added: added_observed,
            removed: removed_observed,
            satisfied: 0,
        })
    }

    pub fn close(&self, console: u32) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to close console {console}: {message}"),
        };
        let (_, initial_ours) = self.observed_ours(console, &rule_tag).map_err(fail)?;
        if initial_ours.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: 0,
            });
        }
        let keys: BTreeSet<RuleKey> = initial_ours.iter().map(|(_, key)| key.clone()).collect();
        let mut failures = Vec::new();
        for key in &keys {
            for permanent in [true, false] {
                if !initial_ours.contains(&(permanent, key.clone())) {
                    continue;
                }
                let tokens = canonical_direct_tokens(key, &rule_tag);
                if let Err(err) = self.remove_direct(permanent, &tokens) {
                    failures.push(format!(
                        "could not remove {} rule for {}: {err}",
                        if permanent { "permanent" } else { "runtime" },
                        key.port
                    ));
                    continue;
                }
                if let Err(err) = self.verify_entry_absent(console, &rule_tag, permanent, key) {
                    failures.push(format!(
                        "could not remove {} rule for {}: {err}",
                        if permanent { "permanent" } else { "runtime" },
                        key.port
                    ));
                }
            }
        }
        let (_, final_ours) = self.observed_ours(console, &rule_tag).map_err(fail)?;
        // Report removals from the observed state, not from our intentions.
        let removed = keys
            .iter()
            .filter(|key| !final_ours.iter().any(|(_, final_key)| final_key == *key))
            .count();
        let remaining_keys: BTreeSet<RuleKey> =
            final_ours.iter().map(|(_, key)| key.clone()).collect();
        if remaining_keys.is_empty() && failures.is_empty() {
            Ok(OpOutcome {
                added: 0,
                removed,
                satisfied: 0,
            })
        } else if removed > 0 {
            Err(OpFailure {
                code: 4,
                message: format!(
                    "partially closed console {console}: removed {removed} rule(s), {} rule(s) remain, failed {}: {}",
                    remaining_keys.len(),
                    failures.len(),
                    failures.join("; ")
                ),
            })
        } else {
            Err(OpFailure {
                code: 1,
                message: format!(
                    "failed to close console {console}: {} rule(s) remain: {}",
                    remaining_keys.len(),
                    failures.join("; ")
                ),
            })
        }
    }

    pub fn status(&self, console: u32, subnets: &[LanSubnet]) -> Result<&'static str, String> {
        let rule_tag = tag(console);
        let expected = expected_keys(console, subnets);
        let conflicts = self.blocking_messages(console, &rule_tag, &expected)?;
        if !conflicts.is_empty() {
            return Ok("blocked");
        }
        let (rules, ours) = self.observed_ours(console, &rule_tag)?;
        let mut foreign_tagged = false;
        for rule in &rules {
            if direct_has_our_tag(rule, &rule_tag)
                && direct_is_ours(rule, console, &rule_tag).is_none()
            {
                foreign_tagged = true;
            }
        }
        let mut stale = false;
        for (_, key) in &ours {
            if !expected.contains(key) {
                stale = true;
            }
        }
        let complete = expected
            .iter()
            .all(|key| ours.contains(&(true, key.clone())) && ours.contains(&(false, key.clone())));
        if complete && !stale && !foreign_tagged && ours.len() == expected.len() * 2 {
            return Ok("open");
        }
        if ours.is_empty() && !foreign_tagged {
            return Ok("closed");
        }
        Ok("partial")
    }
}
