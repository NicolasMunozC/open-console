use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::path::PathBuf;

use crate::backend::{expected_keys, run_checked, OpFailure, OpOutcome, RuleKey};
use crate::net::{validate_lan_subnet, LanSubnet, Subnet};
use crate::ports::{published_ports, tag, Proto};

pub struct UfwBackend {
    pub tool: PathBuf,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UfwAction {
    Allow,
    Deny,
    Reject,
    Limit,
    Unknown,
}

impl UfwAction {
    fn as_str(self) -> &'static str {
        match self {
            UfwAction::Allow => "ALLOW",
            UfwAction::Deny => "DENY",
            UfwAction::Reject => "REJECT",
            UfwAction::Limit => "LIMIT",
            UfwAction::Unknown => "UNKNOWN",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum UfwSource {
    Any,
    Subnet(Subnet),
    OtherV6,
    Unknown,
}

impl UfwSource {
    fn covers(self, inner: Subnet) -> bool {
        match self {
            UfwSource::Any => true,
            UfwSource::Subnet(outer) => subnet_covers(outer, inner),
            UfwSource::OtherV6 | UfwSource::Unknown => false,
        }
    }

    fn overlaps(self, inner: Subnet) -> bool {
        match self {
            UfwSource::Any => true,
            UfwSource::Subnet(outer) => subnet_covers(outer, inner) || subnet_covers(inner, outer),
            UfwSource::OtherV6 => false,
            UfwSource::Unknown => true,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum PortSpec {
    Any,
    Ranges(Vec<(u16, u16)>),
    Unknown,
}

impl PortSpec {
    fn may_match(&self, port: u16) -> bool {
        match self {
            PortSpec::Any | PortSpec::Unknown => true,
            PortSpec::Ranges(ranges) => ranges.iter().any(|(a, b)| *a <= port && port <= *b),
        }
    }

    fn covers(&self, port: u16) -> bool {
        match self {
            PortSpec::Any => true,
            PortSpec::Ranges(ranges) => ranges.iter().any(|(a, b)| *a <= port && port <= *b),
            PortSpec::Unknown => false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ProtoSpec {
    Any,
    One(Proto),
    Unknown,
}

impl ProtoSpec {
    fn may_match(self, proto: Proto) -> bool {
        match self {
            ProtoSpec::Any | ProtoSpec::Unknown => true,
            ProtoSpec::One(p) => p == proto,
        }
    }

    fn covers(self, proto: Proto) -> bool {
        match self {
            ProtoSpec::Any => true,
            ProtoSpec::One(p) => p == proto,
            ProtoSpec::Unknown => false,
        }
    }
}

#[derive(Clone, Debug)]
struct UfwRule {
    action: UfwAction,
    source: UfwSource,
    ports: PortSpec,
    proto: ProtoSpec,
    tag: Option<String>,
    interface: Option<String>,
    restricted: bool,
    raw: String,
}

impl UfwRule {
    fn unknown(raw: &str) -> Self {
        UfwRule {
            action: UfwAction::Unknown,
            source: UfwSource::Unknown,
            ports: PortSpec::Unknown,
            proto: ProtoSpec::Unknown,
            tag: None,
            interface: None,
            restricted: true,
            raw: raw.to_string(),
        }
    }

    fn is_plain_allow_covering(&self, subnet: Subnet, port: u16, proto: Proto) -> bool {
        self.action == UfwAction::Allow
            && !self.restricted
            && self.source.covers(subnet)
            && self.ports.covers(port)
            && self.proto.covers(proto)
    }

    fn may_block(&self, subnet: Subnet, port: u16, proto: Proto) -> bool {
        matches!(
            self.action,
            UfwAction::Deny | UfwAction::Reject | UfwAction::Limit | UfwAction::Unknown
        ) && self.source.overlaps(subnet)
            && self.ports.may_match(port)
            && self.proto.may_match(proto)
    }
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

fn published_set(console: u32) -> BTreeSet<(u16, Proto)> {
    published_ports(console)
        .map(|ports| ports.into_iter().map(|p| (p.port, p.proto)).collect())
        .unwrap_or_default()
}

fn describe_key(key: &RuleKey) -> String {
    format!("{} {}/{}", key.subnet, key.port, key.proto)
}

fn format_failure(action: &str, key: &RuleKey, err: &str) -> String {
    format!("{action} {}: {err}", describe_key(key))
}

fn split_shell(line: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    let mut in_token = false;
    let mut single = false;
    let mut double = false;
    let mut chars = line.chars().peekable();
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

fn parse_ports(expr: &str) -> PortSpec {
    if expr == "any" {
        return PortSpec::Any;
    }
    let mut ranges = Vec::new();
    for part in expr.split(',') {
        if part.is_empty() {
            return PortSpec::Unknown;
        }
        if let Some((a, b)) = part.split_once(':') {
            let (Ok(a), Ok(b)) = (a.parse::<u16>(), b.parse::<u16>()) else {
                return PortSpec::Unknown;
            };
            if a > b {
                return PortSpec::Unknown;
            }
            ranges.push((a, b));
        } else if let Ok(port) = part.parse::<u16>() {
            ranges.push((port, port));
        } else {
            return PortSpec::Unknown;
        }
    }
    if ranges.is_empty() {
        PortSpec::Unknown
    } else {
        PortSpec::Ranges(ranges)
    }
}

fn parse_proto(raw: &str) -> ProtoSpec {
    match raw {
        "any" => ProtoSpec::Any,
        other => match Proto::parse(other) {
            Some(proto) => ProtoSpec::One(proto),
            None => ProtoSpec::Unknown,
        },
    }
}

fn parse_port_token(token: &str, ports: &mut PortSpec, proto: &mut ProtoSpec) {
    let (expr, suffix) = match token.split_once('/') {
        Some((expr, suffix)) => (expr, Some(suffix)),
        None => (token, None),
    };
    *ports = parse_ports(expr);
    if let Some(suffix) = suffix {
        *proto = parse_proto(suffix);
    }
}

fn parse_source(raw: &str) -> UfwSource {
    if raw == "any" {
        return UfwSource::Any;
    }
    if let Ok(subnet) = Subnet::parse(raw) {
        return UfwSource::Subnet(subnet);
    }
    if let Ok(ip) = raw.parse::<Ipv4Addr>() {
        return UfwSource::Subnet(Subnet {
            network: ip,
            prefix: 32,
        });
    }
    if raw.contains(':') {
        UfwSource::OtherV6
    } else {
        UfwSource::Unknown
    }
}

fn parse_rule_line(line: &str) -> UfwRule {
    let raw = line.trim().to_string();
    let tokens = split_shell(&raw);
    if tokens.first().map(String::as_str) != Some("ufw") {
        return UfwRule::unknown(&raw);
    }
    let mut i = 1;
    let mut restricted = false;
    if tokens.get(i).map(String::as_str) == Some("route") {
        restricted = true;
        i += 1;
    }
    let action = match tokens.get(i).map(String::as_str) {
        Some("allow") => UfwAction::Allow,
        Some("deny") => UfwAction::Deny,
        Some("reject") => UfwAction::Reject,
        Some("limit") => UfwAction::Limit,
        _ => return UfwRule::unknown(&raw),
    };
    i += 1;
    let mut source = UfwSource::Any;
    let mut ports = PortSpec::Any;
    let mut proto = ProtoSpec::Any;
    let mut tag = None;
    let mut interface = None;
    // 0 = none, 1 = source side, 2 = destination side, 3 = short target.
    let mut side = 0u8;
    while i < tokens.len() {
        match tokens[i].as_str() {
            "in" | "out" => {
                if tokens.get(i + 1).map(String::as_str) == Some("on") && i + 2 < tokens.len() {
                    interface = Some(tokens[i + 2].clone());
                    restricted = true;
                    i += 3;
                } else {
                    restricted = true;
                    i += 1;
                }
            }
            "on" if i + 1 < tokens.len() => {
                interface = Some(tokens[i + 1].clone());
                restricted = true;
                i += 2;
            }
            "on" => {
                restricted = true;
                i += 1;
            }
            "log" | "log-all" => i += 1,
            "from" if i + 1 < tokens.len() => {
                if side != 0 {
                    restricted = true;
                }
                source = parse_source(&tokens[i + 1]);
                side = 1;
                i += 2;
            }
            "to" if i + 1 < tokens.len() => {
                if side == 2 || side == 3 {
                    restricted = true;
                }
                if tokens[i + 1] != "any" {
                    restricted = true;
                }
                side = 2;
                i += 2;
            }
            "port" if i + 1 < tokens.len() => {
                match side {
                    1 => restricted = true,
                    2 => parse_port_token(&tokens[i + 1], &mut ports, &mut proto),
                    _ => {
                        if side == 3 {
                            restricted = true;
                        }
                        side = 3;
                        parse_port_token(&tokens[i + 1], &mut ports, &mut proto);
                    }
                }
                i += 2;
            }
            "app" if i + 1 < tokens.len() => {
                match side {
                    1 => restricted = true,
                    2 => ports = PortSpec::Unknown,
                    _ => {
                        if side == 3 {
                            restricted = true;
                        }
                        side = 3;
                        ports = PortSpec::Unknown;
                    }
                }
                i += 2;
            }
            "proto" if i + 1 < tokens.len() => {
                proto = parse_proto(&tokens[i + 1]);
                i += 2;
            }
            "comment" if i + 1 < tokens.len() => {
                tag = Some(tokens[i + 1].clone());
                i += 2;
            }
            _ => {
                if side == 0 && interface.is_none() {
                    side = 3;
                    parse_port_token(&tokens[i], &mut ports, &mut proto);
                } else {
                    restricted = true;
                }
                i += 1;
            }
        }
    }
    UfwRule {
        action,
        source,
        ports,
        proto,
        tag,
        interface,
        restricted,
        raw,
    }
}

fn parse_added(text: &str) -> Vec<UfwRule> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.is_empty() || trimmed.starts_with("Added user rules") || trimmed == "(None)" {
            continue;
        }
        rules.push(if trimmed.starts_with("ufw ") {
            parse_rule_line(trimmed)
        } else {
            UfwRule::unknown(trimmed)
        });
    }
    rules
}

fn canonical_line(key: &RuleKey, rule_tag: &str) -> String {
    format!(
        "ufw allow from {} to any port {} proto {} comment '{}'",
        key.subnet,
        key.port,
        key.proto.as_str(),
        rule_tag
    )
}

fn is_ours(rule: &UfwRule, console: u32, wanted_tag: &str) -> Option<RuleKey> {
    if rule.action != UfwAction::Allow || rule.restricted || rule.tag.as_deref() != Some(wanted_tag)
    {
        return None;
    }
    let UfwSource::Subnet(subnet) = rule.source else {
        return None;
    };
    if validate_lan_subnet(subnet).is_err() {
        return None;
    }
    let PortSpec::Ranges(ranges) = &rule.ports else {
        return None;
    };
    if ranges.len() != 1 || ranges[0].0 != ranges[0].1 {
        return None;
    }
    let port = ranges[0].0;
    let ProtoSpec::One(proto) = rule.proto else {
        return None;
    };
    if !published_set(console).contains(&(port, proto)) {
        return None;
    }
    let key = RuleKey {
        subnet: subnet.to_string(),
        port,
        proto,
    };
    if rule.raw != canonical_line(&key, wanted_tag) {
        return None;
    }
    Some(key)
}

fn ours_in(rules: &[UfwRule], console: u32, rule_tag: &str) -> BTreeSet<RuleKey> {
    rules
        .iter()
        .filter_map(|rule| is_ours(rule, console, rule_tag))
        .collect()
}

fn has_foreign_tag(rules: &[UfwRule], console: u32, rule_tag: &str) -> bool {
    rules.iter().any(|rule| {
        rule.tag.as_deref() == Some(rule_tag) && is_ours(rule, console, rule_tag).is_none()
    })
}

#[derive(Default)]
struct KeyEval {
    conflict: Option<String>,
    allowed: bool,
    user_satisfied: bool,
}

impl KeyEval {
    fn blocked(conflict: String) -> Self {
        Self {
            conflict: Some(conflict),
            ..Self::default()
        }
    }
    fn allowed(user_satisfied: bool) -> Self {
        Self {
            allowed: true,
            user_satisfied,
            ..Self::default()
        }
    }
}

fn tagged_restricted_conflict(
    rule: &UfwRule,
    rule_tag: &str,
    subnet: Subnet,
    port: u16,
    proto: Proto,
) -> Option<String> {
    if rule.tag.as_deref() != Some(rule_tag)
        || rule.action != UfwAction::Allow
        || !rule.restricted
        || !rule.source.overlaps(subnet)
        || !rule.ports.may_match(port)
        || !rule.proto.may_match(proto)
    {
        return None;
    }
    Some(match rule.interface.as_deref() {
        Some(iface) => format!(
            "conflict with a user rule (tagged rule only applies to interface '{iface}'): {}",
            rule.raw
        ),
        None => format!(
            "conflict with a user rule (tagged restricted rule): {}",
            rule.raw
        ),
    })
}

fn evaluate_key(rules: &[UfwRule], console: u32, rule_tag: &str, key: &RuleKey) -> KeyEval {
    let Some(subnet) = Subnet::parse(&key.subnet).ok() else {
        return KeyEval::blocked(format!("invalid LAN subnet '{}'", key.subnet));
    };
    for rule in rules {
        if is_ours(rule, console, rule_tag).as_ref() == Some(key) {
            return KeyEval::allowed(false);
        }
        if let Some(detail) =
            tagged_restricted_conflict(rule, rule_tag, subnet, key.port, key.proto)
        {
            return KeyEval::blocked(detail);
        }
        if rule.action == UfwAction::Allow {
            if rule.is_plain_allow_covering(subnet, key.port, key.proto) {
                return KeyEval::allowed(true);
            }
        } else if rule.may_block(subnet, key.port, key.proto) {
            return KeyEval::blocked(format!(
                "conflict with a user rule ({}): {}",
                rule.action.as_str(),
                rule.raw
            ));
        }
    }
    KeyEval::default()
}

impl UfwBackend {
    fn list_rules(&self) -> Result<Vec<UfwRule>, String> {
        let out = run_checked(&self.tool, &["show", "added"], "ufw show added")?;
        Ok(parse_added(&out))
    }

    fn delete_by_spec(&self, key: &RuleKey, rule_tag: &str) -> Result<(), String> {
        let port = key.port.to_string();
        run_checked(
            &self.tool,
            &[
                "--force",
                "delete",
                "allow",
                "from",
                &key.subnet,
                "to",
                "any",
                "port",
                &port,
                "proto",
                key.proto.as_str(),
                "comment",
                rule_tag,
            ],
            &format!("ufw delete {} {}/{}", key.subnet, key.port, key.proto),
        )
        .map(|_| ())
    }

    fn add_key(&self, key: &RuleKey, rule_tag: &str) -> Result<(), String> {
        let port = key.port.to_string();
        run_checked(
            &self.tool,
            &[
                "allow",
                "from",
                &key.subnet,
                "to",
                "any",
                "port",
                &port,
                "proto",
                key.proto.as_str(),
                "comment",
                rule_tag,
            ],
            &format!("ufw add {} {}/{}", key.subnet, key.port, key.proto),
        )
        .map(|_| ())
    }

    fn check_ours_now(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<bool, String> {
        let rules = self.list_rules()?;
        Ok(rules
            .iter()
            .any(|rule| is_ours(rule, console, rule_tag).as_ref() == Some(key)))
    }

    fn verify_added(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<(), String> {
        if self.check_ours_now(console, rule_tag, key)? {
            Ok(())
        } else {
            Err(format!(
                "mutation was not observed in ufw rules for {}",
                describe_key(key)
            ))
        }
    }

    fn verify_deleted(&self, console: u32, rule_tag: &str, key: &RuleKey) -> Result<(), String> {
        if self.check_ours_now(console, rule_tag, key)? {
            Err(format!(
                "delete was not observed in ufw rules for {}",
                describe_key(key)
            ))
        } else {
            Ok(())
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn rollback(
        &self,
        console: u32,
        rule_tag: &str,
        initial_ours: &BTreeSet<RuleKey>,
        applied_adds: &[RuleKey],
        applied_removes: &[RuleKey],
        cause: &str,
    ) -> OpFailure {
        let mut failures = Vec::new();
        for key in applied_adds.iter().rev() {
            let still_ours = self.check_ours_now(console, rule_tag, key).unwrap_or(true);
            if still_ours {
                if let Err(err) = self.delete_by_spec(key, rule_tag) {
                    failures.push(format_failure("could not remove", key, &err));
                }
            }
        }
        for key in applied_removes.iter().rev() {
            if let Err(err) = self.add_key(key, rule_tag) {
                failures.push(format_failure("could not restore", key, &err));
            }
        }
        match self.list_rules() {
            Ok(rules) => {
                let final_ours = ours_in(&rules, console, rule_tag);
                if final_ours == *initial_ours {
                    OpFailure {
                        code: 1,
                        message: format!(
                            "failed to open console {console}: {cause}; rolled back (no changes remain)"
                        ),
                    }
                } else {
                    let mut diff = vec![format!("our tag '{rule_tag}'")];
                    let missing: Vec<String> = initial_ours
                        .difference(&final_ours)
                        .map(describe_key)
                        .collect();
                    let extra: Vec<String> = final_ours
                        .difference(initial_ours)
                        .map(describe_key)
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
        let expected = expected_keys(console, subnets);
        let rules = self.list_rules().map_err(fail)?;
        let initial_ours = ours_in(&rules, console, &rule_tag);
        let stale: BTreeSet<RuleKey> = initial_ours
            .iter()
            .filter(|key| !expected.contains(*key))
            .cloned()
            .collect();
        let mut conflicts = Vec::new();
        let mut satisfied = BTreeSet::new();
        let mut missing = Vec::new();
        for key in &expected {
            let eval = evaluate_key(&rules, console, &rule_tag, key);
            if let Some(detail) = eval.conflict {
                conflicts.push(detail);
                continue;
            }
            if eval.allowed {
                if eval.user_satisfied {
                    satisfied.insert(key.clone());
                }
            } else {
                missing.push(key.clone());
            }
        }
        if !conflicts.is_empty() {
            conflicts.sort();
            conflicts.dedup();
            return Err(OpFailure {
                code: 5,
                message: format!("failed to open console {console}: {}", conflicts.join("; ")),
            });
        }
        if missing.is_empty() && stale.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: satisfied.len(),
            });
        }

        let missing_set: BTreeSet<RuleKey> = missing.iter().cloned().collect();
        let mut applied_adds: Vec<RuleKey> = Vec::new();
        let mut applied_removes: Vec<RuleKey> = Vec::new();

        for key in &stale {
            match self.check_ours_now(console, &rule_tag, key) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    let cause = format!("cannot verify stale {}: {err}", describe_key(key));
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
            if let Err(err) = self.delete_by_spec(key, &rule_tag) {
                let cause = format!("cannot remove stale {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_removes.push(key.clone());
            if let Err(err) = self.verify_deleted(console, &rule_tag, key) {
                let cause = format!("cannot remove stale {}: {err}", describe_key(key));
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

        for key in &missing {
            let now = match self.list_rules() {
                Ok(now) => now,
                Err(err) => {
                    let cause = format!("cannot re-check {}: {err}", describe_key(key));
                    return Err(self.rollback(
                        console,
                        &rule_tag,
                        &initial_ours,
                        &applied_adds,
                        &applied_removes,
                        &cause,
                    ));
                }
            };
            let eval = evaluate_key(&now, console, &rule_tag, key);
            if let Some(detail) = eval.conflict {
                let cause = detail;
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            if eval.allowed {
                if eval.user_satisfied {
                    satisfied.insert(key.clone());
                }
                continue;
            }
            if let Err(err) = self.add_key(key, &rule_tag) {
                let cause = format!("cannot add {}: {err}", describe_key(key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_adds.push(key.clone());
            if let Err(err) = self.verify_added(console, &rule_tag, key) {
                let cause = format!("cannot add {}: {err}", describe_key(key));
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

        let final_rules = match self.list_rules() {
            Ok(rules) => rules,
            Err(err) => {
                let cause = format!("cannot verify final state: {err}");
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
        };
        let final_ours = ours_in(&final_rules, console, &rule_tag);
        let mut final_satisfied = BTreeSet::new();
        for key in &expected {
            let eval = evaluate_key(&final_rules, console, &rule_tag, key);
            if let Some(detail) = eval.conflict {
                let cause = format!("postcondition {detail}");
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &initial_ours,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            if eval.allowed {
                if eval.user_satisfied {
                    final_satisfied.insert(key.clone());
                }
            } else if !final_ours.contains(key) {
                let cause = format!("expected rule {} was not observed", describe_key(key));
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
        if final_ours.iter().any(|key| !expected.contains(key)) {
            let cause = "stale tagged rules remain after open".to_string();
            return Err(self.rollback(
                console,
                &rule_tag,
                &initial_ours,
                &applied_adds,
                &applied_removes,
                &cause,
            ));
        }
        let added_observed = missing_set
            .iter()
            .filter(|key| final_ours.contains(*key) || final_satisfied.contains(*key))
            .count();
        let removed_observed = stale
            .iter()
            .filter(|key| !final_ours.contains(*key))
            .count();
        Ok(OpOutcome {
            added: added_observed,
            removed: removed_observed,
            satisfied: final_satisfied.len(),
        })
    }

    pub fn close(&self, console: u32) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let fail = |message: String| OpFailure {
            code: 1,
            message: format!("failed to close console {console}: {message}"),
        };
        let rules = self.list_rules().map_err(fail)?;
        let initial_ours = ours_in(&rules, console, &rule_tag);
        if initial_ours.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
                satisfied: 0,
            });
        }
        let mut failures = Vec::new();
        let mut attempted = Vec::new();
        for key in &initial_ours {
            match self.check_ours_now(console, &rule_tag, key) {
                Ok(true) => {}
                Ok(false) => continue,
                Err(err) => {
                    failures.push(format_failure("could not check", key, &err));
                    continue;
                }
            }
            attempted.push(key.clone());
            if let Err(err) = self.delete_by_spec(key, &rule_tag) {
                failures.push(format_failure("could not remove", key, &err));
                continue;
            }
            if let Err(err) = self.verify_deleted(console, &rule_tag, key) {
                failures.push(format_failure("could not remove", key, &err));
            }
        }
        let final_rules = self.list_rules().map_err(fail)?;
        let final_ours = ours_in(&final_rules, console, &rule_tag);
        let removed = attempted
            .iter()
            .filter(|key| !final_ours.contains(*key))
            .count();
        let remaining = final_ours.len();
        if remaining == 0 && failures.is_empty() {
            Ok(OpOutcome {
                added: 0,
                removed,
                satisfied: 0,
            })
        } else if removed > 0 {
            Err(OpFailure {
                code: 4,
                message: format!(
                    "partially closed console {console}: removed {removed} rule(s), {remaining} rule(s) remain, failed {}: {}",
                    failures.len(),
                    failures.join("; ")
                ),
            })
        } else {
            Err(OpFailure {
                code: 1,
                message: format!(
                    "failed to close console {console}: {remaining} rule(s) remain: {}",
                    failures.join("; ")
                ),
            })
        }
    }

    pub fn status(&self, console: u32, subnets: &[LanSubnet]) -> Result<&'static str, String> {
        let rule_tag = tag(console);
        let rules = self.list_rules()?;
        let expected = expected_keys(console, subnets);
        let initial_ours = ours_in(&rules, console, &rule_tag);
        let stale = initial_ours.iter().any(|key| !expected.contains(key));
        let foreign = has_foreign_tag(&rules, console, &rule_tag);
        let mut allowed = 0usize;
        for key in &expected {
            let eval = evaluate_key(&rules, console, &rule_tag, key);
            if eval.conflict.is_some() {
                return Ok("blocked");
            }
            if eval.allowed {
                allowed += 1;
            }
        }
        if allowed == expected.len() && !stale && !foreign {
            return Ok("open");
        }
        if allowed == 0 && !stale && !foreign {
            return Ok("closed");
        }
        Ok("partial")
    }
}
