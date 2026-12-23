use std::collections::BTreeSet;
use std::path::PathBuf;

use crate::backend::{expected_keys, run_checked, OpFailure, OpOutcome, RuleKey};
use crate::net::LanSubnet;
use crate::ports::{tag, Proto};

pub struct UfwBackend {
    pub tool: PathBuf,
}

struct UfwRule {
    number: usize,
    key: RuleKey,
}

fn describe_rule(tag: &str, key: &RuleKey) -> String {
    format!("rule '{tag}' {} {}/{}", key.subnet, key.port, key.proto)
}

fn format_failure(action: &str, tag: &str, key: &RuleKey, err: &str) -> String {
    format!("{action} {}: {err}", describe_rule(tag, key))
}

impl UfwBackend {
    fn list_rules(&self, wanted_tag: &str) -> Result<Vec<UfwRule>, String> {
        let out = run_checked(&self.tool, &["status", "numbered"], "ufw status numbered")?;
        parse_numbered(&out, wanted_tag)
    }

    fn delete_number(&self, number: usize) -> Result<(), String> {
        let n = number.to_string();
        run_checked(
            &self.tool,
            &["--force", "delete", &n],
            &format!("ufw delete {number}"),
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

    fn delete_key(&self, key: &RuleKey, rule_tag: &str) -> Result<(), String> {
        let rules = self.list_rules(rule_tag)?;
        let Some(rule) = rules.iter().find(|rule| rule.key == *key) else {
            return Ok(());
        };
        self.delete_number(rule.number)
    }

    fn rollback(
        &self,
        console: u32,
        rule_tag: &str,
        added: &[RuleKey],
        removed: &[RuleKey],
        cause: &str,
    ) -> OpFailure {
        let mut failures = Vec::new();
        for key in added.iter().rev() {
            if let Err(err) = self.delete_key(key, rule_tag) {
                failures.push(format_failure("could not remove", rule_tag, key, &err));
            }
        }
        for key in removed.iter().rev() {
            if let Err(err) = self.add_key(key, rule_tag) {
                failures.push(format_failure("could not restore", rule_tag, key, &err));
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
        let rule_tag = tag(console);
        let expected = expected_keys(console, subnets);
        let current = self.list_rules(&rule_tag).map_err(|err| OpFailure {
            code: 1,
            message: format!("failed to open console {console}: {err}"),
        })?;

        let present: BTreeSet<RuleKey> = current.iter().map(|rule| rule.key.clone()).collect();
        let missing: Vec<RuleKey> = expected
            .iter()
            .filter(|key| !present.contains(*key))
            .cloned()
            .collect();

        let mut stale: Vec<UfwRule> = current
            .iter()
            .filter(|rule| !expected.contains(&rule.key))
            .map(|rule| UfwRule {
                number: rule.number,
                key: rule.key.clone(),
            })
            .collect();
        stale.sort_by_key(|rule| std::cmp::Reverse(rule.number));

        if missing.is_empty() && stale.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
            });
        }

        let mut applied_adds: Vec<RuleKey> = Vec::new();
        let mut applied_removes: Vec<RuleKey> = Vec::new();

        for rule in &stale {
            if let Err(err) = self.delete_number(rule.number) {
                let cause = format!(
                    "cannot remove stale {}: {err}",
                    describe_rule(&rule_tag, &rule.key)
                );
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_removes.push(rule.key.clone());
        }

        for key in &missing {
            if let Err(err) = self.add_key(key, &rule_tag) {
                let cause = format!("cannot add {}: {err}", describe_rule(&rule_tag, key));
                return Err(self.rollback(
                    console,
                    &rule_tag,
                    &applied_adds,
                    &applied_removes,
                    &cause,
                ));
            }
            applied_adds.push(key.clone());
        }

        Ok(OpOutcome {
            added: applied_adds.len(),
            removed: applied_removes.len(),
        })
    }

    pub fn close(&self, console: u32) -> Result<OpOutcome, OpFailure> {
        let rule_tag = tag(console);
        let current = self.list_rules(&rule_tag).map_err(|err| OpFailure {
            code: 1,
            message: format!("failed to close console {console}: {err}"),
        })?;
        if current.is_empty() {
            return Ok(OpOutcome {
                added: 0,
                removed: 0,
            });
        }
        let mut ordered = current;
        ordered.sort_by_key(|rule| std::cmp::Reverse(rule.number));
        let mut removed = 0usize;
        let mut failures = Vec::new();
        for rule in ordered {
            match self.delete_number(rule.number) {
                Ok(()) => removed += 1,
                Err(err) => failures.push(format_failure(
                    "could not remove",
                    &rule_tag,
                    &rule.key,
                    &err,
                )),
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
        let rule_tag = tag(console);
        let rules = self.list_rules(&rule_tag)?;
        if rules.is_empty() {
            return Ok("closed");
        }
        let expected = expected_keys(console, subnets);
        let present: BTreeSet<RuleKey> = rules.iter().map(|rule| rule.key.clone()).collect();
        if present == expected && rules.len() == expected.len() {
            Ok("open")
        } else {
            Ok("partial")
        }
    }
}

fn parse_numbered(text: &str, wanted_tag: &str) -> Result<Vec<UfwRule>, String> {
    let mut rules = Vec::new();
    for line in text.lines() {
        let trimmed = line.trim_start();
        if !trimmed.starts_with('[') {
            continue;
        }
        let close = trimmed
            .find(']')
            .ok_or_else(|| format!("cannot parse ufw status line: {line}"))?;
        let number: usize = trimmed[1..close]
            .trim()
            .parse()
            .map_err(|_| format!("cannot parse ufw rule number in line: {line}"))?;
        let rest = trimmed[close + 1..].trim_start();
        let (body, comment) = match rest.find(" # ") {
            Some(idx) => (&rest[..idx], rest[idx + 3..].trim()),
            None => (rest, ""),
        };
        if comment != wanted_tag {
            continue;
        }
        let tokens: Vec<&str> = body.split_whitespace().collect();
        if tokens.len() < 4 {
            return Err(format!("cannot parse tagged ufw rule line: {line}"));
        }
        let target = tokens[0];
        let (port_raw, proto_raw) = target
            .split_once('/')
            .ok_or_else(|| format!("cannot parse ufw target '{target}' in line: {line}"))?;
        let port: u16 = port_raw
            .parse()
            .map_err(|_| format!("cannot parse ufw port '{port_raw}' in line: {line}"))?;
        let proto = Proto::parse(proto_raw)
            .ok_or_else(|| format!("cannot parse ufw protocol '{proto_raw}' in line: {line}"))?;
        let allow_idx = tokens
            .iter()
            .position(|token| *token == "ALLOW")
            .ok_or_else(|| format!("cannot parse ufw action in line: {line}"))?;
        if tokens.get(allow_idx + 1) != Some(&"IN") {
            return Err(format!("tagged ufw rule is not an ALLOW IN rule: {line}"));
        }
        let source = tokens
            .get(allow_idx + 2)
            .ok_or_else(|| format!("cannot parse ufw source in line: {line}"))?;
        let subnet = crate::net::Subnet::parse(source)
            .map_err(|err| format!("cannot parse ufw source '{source}' in line: {line}: {err}"))?;
        rules.push(UfwRule {
            number,
            key: RuleKey {
                subnet: subnet.to_string(),
                port,
                proto,
            },
        });
    }
    Ok(rules)
}
