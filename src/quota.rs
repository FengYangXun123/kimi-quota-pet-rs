use std::path::PathBuf;

use serde_json::Value;

use crate::creds;
use crate::util::{log, value_unix};

#[derive(Clone, Debug)]
pub struct Reading {
    /// Value shown on the tablet: remaining plan % (plan mode) or extra CNY balance.
    pub remaining: f64,
    pub is_plan: bool,
    pub month_reset_at: Option<f64>,
    pub p5h_rem_pct: Option<f64>,
    pub reset5h_at: Option<f64>,
    pub source: String,
}

impl Reading {
    pub fn rem_text(&self) -> String {
        format!("{:.2}", round2(self.remaining))
    }
    pub fn used_text(&self) -> String {
        let r = round2(self.remaining).clamp(0.0, 100.0);
        format!("{:.2}", round2(100.0 - r))
    }
    pub fn low_quota(&self) -> bool {
        if self.is_plan {
            self.remaining <= 10.0
        } else {
            self.remaining <= 5.0
        }
    }
}

#[derive(Debug)]
pub struct FetchFailure {
    pub no_cred: bool,
    pub why: String,
}

pub fn round1(v: f64) -> f64 {
    (v * 10.0).round() / 10.0
}
pub fn round2(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}
pub fn round4(v: f64) -> f64 {
    (v * 10000.0).round() / 10000.0
}

fn cents_from_micro(micro: f64) -> f64 {
    let c = micro / 1e6;
    if c > 0.0 && c < 1.0 {
        1.0
    } else {
        c.round()
    }
}

fn root_obj<'a>(v: &'a Value) -> &'a Value {
    if v.get("usages").is_some() || v.get("limits").is_some() || v.get("usage").is_some() {
        v
    } else {
        v.get("data").filter(|d| d.is_object()).unwrap_or(v)
    }
}

pub fn parse_usages_5h(root: &Value) -> (Option<f64>, Option<f64>) {
    let mut p5: Option<f64> = None;
    let mut at5: Option<f64> = None;
    if let Some(limits) = root.get("limits").and_then(|x| x.as_array()) {
        for it in limits {
            let dur = it.get("window").and_then(|w| w.get("duration")).or_else(|| it.get("duration")).and_then(|x| x.as_f64());
            let unit = it.get("window").and_then(|w| w.get("timeUnit")).or_else(|| it.get("timeUnit")).and_then(|x| x.as_str());
            let is5h = (dur == Some(300.0) && (unit.is_none() || unit == Some("TIME_UNIT_MINUTE")))
                || (dur == Some(5.0) && unit == Some("TIME_UNIT_HOUR"));
            if !is5h {
                continue;
            }
            let det = it.get("detail").filter(|d| d.is_object()).unwrap_or(it);
            let lim = det.get("limit").and_then(|x| x.as_f64());
            let rem = det
                .get("remaining")
                .and_then(|x| x.as_f64())
                .or_else(|| match (lim, det.get("used").and_then(|x| x.as_f64())) {
                    (Some(l), Some(u)) => Some(l - u),
                    _ => None,
                });
            if let (Some(l), Some(r)) = (lim, rem) {
                if l > 0.0 {
                    p5 = Some(round1((r / l * 100.0).clamp(0.0, 100.0)));
                    at5 = value_unix(det.get("resetTime").or_else(|| det.get("reset_time")));
                }
            }
        }
    }
    if let Some(l5) = root.get("usages").and_then(|u| u.get("limit_5h")) {
        if let Some(ur) = l5.get("used_ratio").and_then(|x| x.as_f64()) {
            p5 = Some(round1((1.0 - ur) * 100.0).clamp(0.0, 100.0));
            if let Some(t) = value_unix(l5.get("reset_time")) {
                at5 = Some(t);
            }
        }
    }
    (p5, at5)
}

pub fn parse_usages_plan(root: &Value) -> Option<(f64, f64, Option<f64>)> {
    let mt = root.get("usages")?.get("limit_month_total")?;
    let used_ratio = mt.get("used_ratio").and_then(|x| x.as_f64())?;
    let at_month = value_unix(mt.get("reset_time"));
    let mut extra_cny = 0.0;
    if let Some(bw) = root.get("booster_wallet") {
        if let Some(bal) = bw.get("balance") {
            let btype = bal.get("type").and_then(|x| x.as_str());
            if btype.is_none() || btype == Some("BOOSTER") {
                if let Some(amt) = bal.get("amountLeft").and_then(|x| x.as_f64()) {
                    extra_cny = cents_from_micro(amt) / 100.0;
                } else if let Some(pc) = bw.get("combinedMoneyLeft").and_then(|c| c.get("priceInCents")).and_then(|x| x.as_f64()) {
                    extra_cny = pc / 100.0;
                }
            }
        }
    }
    Some((used_ratio, extra_cny, at_month))
}

fn format_reading(used_ratio: f64, extra_cny: f64, _source: &str) -> Result<(f64, bool), String> {
    let plan_remain = ((1.0 - used_ratio) * 100.0).max(0.0);
    if plan_remain > 0.5 {
        Ok((round2(plan_remain), true))
    } else {
        Ok((round4(extra_cny), false))
    }
}

fn from_usages_body(body: &[u8], src: &str) -> Result<Reading, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "invalid json from /usages")?;
    let root = root_obj(&v);
    let (used_ratio, extra_cny, at_month) = parse_usages_plan(root).ok_or_else(|| "usages payload has no limit_month_total".to_string())?;
    let (p5, at5) = parse_usages_5h(root);
    let (remaining, is_plan) = format_reading(used_ratio, extra_cny, src)?;
    log(&format!(
        "usages ok: planUsed={:.4} remain={:.2} extra={:.2} mode={} src={} 5h_rem={}",
        used_ratio,
        remaining,
        extra_cny,
        if is_plan { "plan%" } else { "extraCNY" },
        src,
        p5.map(|x| format!("{:.1}", x)).unwrap_or_else(|| "--".into())
    ));
    Ok(Reading {
        remaining,
        is_plan,
        month_reset_at: at_month,
        p5h_rem_pct: p5,
        reset5h_at: at5,
        source: src.to_string(),
    })
}

fn find_key_recursive<'a>(v: &'a Value, key: &str) -> Option<&'a Value> {
    match v {
        Value::Object(m) => {
            if let Some(x) = m.get(key) {
                return Some(x);
            }
            for (_, child) in m {
                if let Some(found) = find_key_recursive(child, key) {
                    return Some(found);
                }
            }
            None
        }
        Value::Array(a) => a.iter().find_map(|c| find_key_recursive(c, key)),
        _ => None,
    }
}

fn from_desktop_body(body: &[u8], src: &str) -> Result<Reading, String> {
    let v: Value = serde_json::from_slice(body).map_err(|_| "invalid json from stats")?;
    if v.get("subscriptionBalance").is_none() && find_key_recursive(&v, "moneyLeft").is_none() {
        return Err("unexpected desktop stats payload".into());
    }
    let used_ratio = find_key_recursive(&v, "amountUsedRatio").and_then(|x| x.as_f64()).unwrap_or(1.0);
    let extra_cny = find_key_recursive(&v, "moneyLeft")
        .and_then(|m| m.get("priceInCents"))
        .and_then(|x| x.as_f64())
        .map(|c| c / 100.0)
        .unwrap_or(0.0);
    let at_month = v
        .get("subscriptionBalance")
        .and_then(|s| value_unix(s.get("expireTime")))
        .or_else(|| value_unix(find_key_recursive(&v, "expireTime")));
    let reset5 = value_unix(find_key_recursive(&v, "ratelimitCode5h").and_then(|r| r.get("resetTime")).or_else(|| find_key_recursive(&v, "ratelimitCode5h")));
    let (remaining, is_plan) = format_reading(used_ratio, extra_cny, src)?;
    log(&format!(
        "desktop ok: planRemain={:.2} extra={:.2} mode={}",
        remaining,
        extra_cny,
        if is_plan { "plan%" } else { "extraCNY" }
    ));
    Ok(Reading {
        remaining,
        is_plan,
        month_reset_at: at_month,
        p5h_rem_pct: None,
        reset5h_at: reset5,
        source: src.to_string(),
    })
}

fn fetch_from_kimi_code(exe_dir: &PathBuf) -> Result<Reading, String> {
    let why: String;
    match creds::kimi_code_access_token(false) {
        Ok(oauth) => {
            let mut why_inner = "oauth token unavailable".to_string();
            let mut tok = oauth;
            for attempt in 0..2 {
                match creds::fetch_usages(&tok) {
                    Ok(body) => match from_usages_body(&body, "kimi-code-oauth") {
                        Ok(r) => return Ok(r),
                        Err(e) => {
                            why_inner = e;
                            break;
                        }
                    },
                    Err(e) => {
                        why_inner = e.clone();
                        if attempt == 0 && e.contains("401") {
                            if let Ok(fresh) = creds::kimi_code_access_token(true) {
                                tok = fresh;
                                continue;
                            }
                        }
                        break;
                    }
                }
            }
            log(&format!("kimi-code oauth /usages not used: {}", why_inner));
            why = why_inner;
        }
        Err(e) => {
            why = e;
        }
    }

    if let Some(key) = creds::kimi_code_api_key(exe_dir) {
        match creds::fetch_usages(&key) {
            Ok(body) => match from_usages_body(&body, "kimi-code-key") {
                Ok(r) => return Ok(r),
                Err(e) => log(&format!("kimi-code api key usages skipped: {}", e)),
            },
            Err(e) => log(&format!("kimi-code api key /usages failed: {}", e)),
        }
    }
    Err(why)
}

pub fn fetch_reading(exe_dir: &PathBuf) -> Result<Reading, FetchFailure> {
    if let Ok(t) = std::env::var("DSHPET_KIMI_TOKEN") {
        if !t.is_empty() {
            return match creds::fetch_desktop_stats(&t).and_then(|b| from_desktop_body(&b, "env-token")) {
                Ok(r) => Ok(r),
                Err(why) => Err(FetchFailure { no_cred: false, why }),
            };
        }
    }
    let kc_err = match fetch_from_kimi_code(exe_dir) {
        Ok(r) => return Ok(r),
        Err(e) => Some(e),
    };
    match creds::read_desktop_token() {
        Ok(tok) => match creds::fetch_desktop_stats(&tok).and_then(|b| from_desktop_body(&b, "desktop")) {
            Ok(r) => Ok(r),
            Err(why) => Err(FetchFailure { no_cred: false, why }),
        },
        Err(_) => Err(FetchFailure {
            no_cred: kc_err.as_deref().map(|e| e.contains("not found")).unwrap_or(true),
            why: kc_err.unwrap_or_else(|| "no credential on either source".into()),
        }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn usages_prefers_total_not_code_sublimit() {
        let v = json!({
            "usages": {
                "limit_month_total": { "used_ratio": 0.0266, "reset_time": "2027-01-01T00:00:00Z" },
                "limit_month_code": { "used_ratio": 0.88 },
                "limit_5h": { "used_ratio": 0.202, "reset_time": "2026-12-26T20:00:00Z" }
            },
            "booster_wallet": { "balance": { "type": "BOOSTER", "amountLeft": 62500000 } }
        });
        let r = from_usages_body(v.to_string().as_bytes(), "test").unwrap();
        assert!(r.is_plan);
        assert!((r.remaining - 97.34).abs() < 1e-9);
        assert_eq!(r.used_text(), "2.66");
        assert_eq!(r.rem_text(), "97.34");
        assert!((r.p5h_rem_pct.unwrap() - 79.8).abs() < 1e-6);
    }

    #[test]
    fn exhausted_plan_switches_to_booster_cny() {
        let v = json!({
            "usages": { "limit_month_total": { "used_ratio": 1.0 } },
            "booster_wallet": { "balance": { "type": "BOOSTER", "amountLeft": 625000000 } }
        });
        let r = from_usages_body(v.to_string().as_bytes(), "test").unwrap();
        assert!(!r.is_plan);
        assert!((r.remaining - 6.25).abs() < 1e-9);
        assert_eq!(r.rem_text(), "6.25");
    }
}
