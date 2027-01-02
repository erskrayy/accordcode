use std::time::{SystemTime, UNIX_EPOCH};

use crate::config::Price;

/// Prices are in USD per 1M tokens. Built-in rates verified against official
/// provider pricing pages on 2026-12-20. A user entry in config.json `prices`
/// always takes precedence.
struct BuiltinPrice {
    model: &'static str,
    input: f64,
    output: f64,
    cached_input: Option<f64>,
    cache_write: Option<f64>,
}

const fn price(
    model: &'static str,
    input: f64,
    output: f64,
    cached_input: Option<f64>,
    cache_write: Option<f64>,
) -> BuiltinPrice {
    BuiltinPrice {
        model,
        input,
        output,
        cached_input,
        cache_write,
    }
}

// DeepSeek: `deepseek-flash` and `deepseek-v4-pro`. DeepSeek bills cache misses
// at the input rate and halves all rates outside peak UTC windows.
const DEEPSEEK_FLASH: (f64, f64, f64) = (0.3, 1.2, 0.006);
const DEEPSEEK_PRO: (f64, f64, f64) = (1.32, 3.96, 0.044);

const KIMI_PRICES: &[BuiltinPrice] = &[
    price("kimi-k3.1-pro-highspeed", 4.0, 20.0, Some(0.2), Some(4.0)),
    price("kimi-k3.1-pro", 2.0, 10.0, Some(0.2), Some(2.0)),
    price("kimi-k3", 3.0, 15.0, Some(0.3), Some(3.0)),
    price("kimi-k2.7-code-highspeed", 1.9, 8.0, Some(0.38), None),
    price("kimi-k2.7-code", 0.95, 4.0, Some(0.19), None),
    price("kimi-k2.6", 0.95, 4.0, Some(0.16), None),
];

const ANTHROPIC_PRICES: &[BuiltinPrice] = &[
    price("claude-opus-4-5", 5.0, 25.0, Some(0.5), Some(6.25)),
    price("claude-opus-4-6", 5.0, 25.0, Some(0.5), Some(6.25)),
    price("claude-opus-4-7", 5.0, 25.0, Some(0.5), Some(6.25)),
    price("claude-opus-4-8", 5.0, 25.0, Some(0.5), Some(6.25)),
    price("claude-opus-5-5", 4.0, 20.0, Some(0.2), Some(5.0)),
    price("claude-opus-5", 5.0, 25.0, Some(0.5), Some(6.25)),
    price("claude-opus-4-1", 15.0, 75.0, Some(1.5), Some(18.75)),
    price("claude-opus-4", 15.0, 75.0, Some(1.5), Some(18.75)),
    price("claude-sonnet-5-5", 2.0, 10.0, Some(0.1), Some(2.5)),
    price("claude-sonnet-5", 2.0, 10.0, Some(0.2), Some(2.5)),
    price("claude-sonnet-4-6", 3.0, 15.0, Some(0.3), Some(3.75)),
    price("claude-sonnet-4-5", 3.0, 15.0, Some(0.3), Some(3.75)),
    price("claude-sonnet-4", 3.0, 15.0, Some(0.3), Some(3.75)),
    price("claude-haiku-5-5", 0.1, 0.5, Some(0.01), Some(0.125)),
    price("claude-haiku-4-5", 1.0, 5.0, Some(0.1), Some(1.25)),
    price("claude-fable-5-2", 8.0, 40.0, Some(0.2), Some(10.0)),
    price("claude-fable-5-1", 10.0, 50.0, Some(0.25), Some(12.5)),
    price("claude-fable-5", 10.0, 50.0, Some(1.0), Some(12.5)),
    price("claude-mythos-5-2", 8.0, 40.0, Some(0.2), Some(10.0)),
    price("claude-mythos-5-1", 10.0, 50.0, Some(0.25), Some(12.5)),
    price("claude-mythos-5", 10.0, 50.0, Some(1.0), Some(12.5)),
    price("claude-3-7-sonnet", 3.0, 15.0, Some(0.3), Some(3.75)),
    price("claude-3-5-sonnet", 3.0, 15.0, Some(0.3), Some(3.75)),
    price("claude-3-5-haiku", 0.8, 4.0, Some(0.08), Some(1.0)),
    price("claude-3-opus", 15.0, 75.0, Some(1.5), Some(18.75)),
    price("claude-3-haiku", 0.25, 1.25, Some(0.03), Some(0.3125)),
];

const OPENAI_PRICES: &[BuiltinPrice] = &[
    price("gpt-6.3-astra", 8.0, 40.0, Some(0.4), Some(10.0)),
    price("gpt-6.2-astra", 8.0, 40.0, Some(0.4), Some(10.0)),
    price("gpt-6.2-sol", 2.0, 10.0, Some(0.1), Some(2.5)),
    price("gpt-6.1-terra", 1.0, 5.0, Some(0.05), Some(1.25)),
    price("gpt-6.1-sol", 2.0, 10.0, Some(0.1), Some(2.5)),
    price("gpt-6-luna", 0.1, 0.5, Some(0.01), Some(0.125)),
    price("gpt-6-astra", 10.0, 50.0, Some(1.0), Some(12.5)),
    price("gpt-6-sol", 2.0, 10.0, Some(0.2), Some(2.5)),
    price("gpt-5.6-sol", 5.0, 30.0, Some(0.5), Some(6.25)),
    price("gpt-5.6-terra", 2.0, 12.0, Some(0.2), Some(2.5)),
    price("gpt-5.6-luna", 0.2, 1.2, Some(0.02), Some(0.25)),
    price("gpt-5.5-pro", 30.0, 180.0, None, None),
    price("gpt-5.5", 5.0, 30.0, Some(0.5), None),
    price("gpt-5.4-pro", 30.0, 180.0, None, None),
    price("gpt-5.4-mini", 0.75, 4.5, Some(0.075), None),
    price("gpt-5.4-nano", 0.2, 1.25, Some(0.02), None),
    price("gpt-5.4", 2.5, 15.0, Some(0.25), None),
    price("gpt-5.2-pro", 21.0, 168.0, None, None),
    price("gpt-5.2", 1.75, 14.0, Some(0.175), None),
    price("gpt-5.1", 1.25, 10.0, Some(0.125), None),
    price("gpt-4.1-mini", 0.4, 1.6, Some(0.1), None),
    price("gpt-4.1", 2.0, 8.0, Some(0.5), None),
    price("gpt-4o-mini", 0.15, 0.6, Some(0.075), None),
    price("gpt-4o", 2.5, 10.0, Some(1.25), None),
];

impl BuiltinPrice {
    fn to_price(&self) -> Price {
        Price {
            input_per_million: self.input,
            output_per_million: self.output,
            cached_input_per_million: self.cached_input,
            cache_write_per_million: self.cache_write,
        }
    }
}

fn normalize_model_id(model_id: &str) -> String {
    let mut id = model_id.trim().to_ascii_lowercase();
    if let Some(("anthropic" | "openai" | "deepseek" | "moonshotai", last)) = id.split_once('/') {
        id = last.to_owned();
    }
    id = id.replace('_', "-");
    // Anthropic-style dated snapshots: claude-sonnet-4-5-20250929.
    if id.len() > 9
        && id.as_bytes()[id.len() - 9] == b'-'
        && id.as_bytes()[id.len() - 8..].iter().all(u8::is_ascii_digit)
    {
        id.truncate(id.len() - 9);
    }
    id
}

fn lookup_table(model_id: &str, table: &[BuiltinPrice]) -> Option<Price> {
    let normalized = normalize_model_id(model_id);
    let mut candidates = vec![normalized.clone()];
    let dotted = normalized.replace('.', "-");
    if dotted != normalized {
        candidates.push(dotted);
    }
    for candidate in &candidates {
        for entry in table {
            if candidate == entry.model {
                return Some(entry.to_price());
            }
        }
    }
    None
}

/// Returns true during DeepSeek's peak UTC windows: Mon–Fri 01:00–04:00 and
/// 06:00–10:00 UTC. Estimate only: no Chinese holiday calendar.
pub fn deepseek_peak_at(unix_seconds: u64) -> bool {
    let days = (unix_seconds / 86_400) as i64;
    let hour = ((unix_seconds % 86_400) / 3_600) as u32;
    let weekday = (days + 3).rem_euclid(7) as u32; // Monday = 0
    weekday < 5 && matches!(hour, 1..=3 | 6..=9)
}

fn deepseek_price(pro: bool, peak: bool) -> Price {
    let (miss, output, hit) = if pro { DEEPSEEK_PRO } else { DEEPSEEK_FLASH };
    let factor = if peak { 1.0 } else { 0.5 };
    Price {
        input_per_million: miss * factor,
        output_per_million: output * factor,
        cached_input_per_million: Some(hit * factor),
        cache_write_per_million: None,
    }
}

fn builtin_price_at(model_id: &str, unix_seconds: u64) -> Option<Price> {
    let normalized = normalize_model_id(model_id);
    let dotted = normalized.replace('.', "-");
    let matches = |name: &str| normalized == name || dotted == name;
    if matches("deepseek-flash")
        || matches("deepseek-v4-flash")
        || matches("deepseek-v4-flash-vision-exp")
        || matches("deepseek-chat")
    {
        return Some(deepseek_price(false, deepseek_peak_at(unix_seconds)));
    }
    if matches("deepseek-v4-pro") || matches("deepseek-reasoner") {
        return Some(deepseek_price(true, deepseek_peak_at(unix_seconds)));
    }
    lookup_table(model_id, KIMI_PRICES)
        .or_else(|| lookup_table(model_id, ANTHROPIC_PRICES))
        .or_else(|| lookup_table(model_id, OPENAI_PRICES))
}

pub fn builtin_price(model_id: &str) -> Option<Price> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs());
    builtin_price_at(model_id, now)
}

pub fn resolve_price(
    prices: &std::collections::BTreeMap<String, Price>,
    connection_id: &str,
    model_id: &str,
) -> Option<Price> {
    prices
        .get(&format!("{connection_id}:{model_id}"))
        .or_else(|| prices.get(model_id))
        .cloned()
        .or_else(|| builtin_price(model_id))
}

#[cfg(test)]
pub fn format_usd(value: f64) -> String {
    if !value.is_finite() || value <= 0.0 {
        "$0.0000".to_owned()
    } else if value < 0.0001 {
        "<$0.0001".to_owned()
    } else {
        format!("${value:.4}")
    }
}

/// Keep the full represented monetary calculation; small valid costs should
/// not collapse into an upper bound or a fabricated zero.
pub fn format_calculated_usd(value: f64) -> String {
    if !value.is_finite() || value < 0.0 {
        return "—".into();
    }
    let mut repr = value.to_string();
    if let Some((_, fraction)) = repr.split_once('.') {
        if fraction.len() < 4 {
            repr.push_str(&"0".repeat(4 - fraction.len()));
        }
    } else if !repr.contains(['e', 'E']) {
        repr.push_str(".0000");
    }
    format!("${repr}")
}

#[cfg(test)]
pub fn format_total_cost(total: f64, known: bool) -> String {
    let mut text = format_usd(total);
    if !known {
        if total <= 0.0 {
            text = "$?".to_owned();
        } else {
            text.push_str("+?");
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_prices_cover_official_providers() {
        let kimi = builtin_price_at("kimi-k3.1-pro", 0).unwrap();
        assert_eq!(kimi.input_per_million, 2.0);
        assert_eq!(kimi.output_per_million, 10.0);
        assert_eq!(kimi.cached_input_per_million, Some(0.2));
        let claude = builtin_price_at("claude-sonnet-5-5-20260101", 0).unwrap();
        assert_eq!(claude.input_per_million, 2.0);
        assert_eq!(claude.output_per_million, 10.0);
        let prefixed = builtin_price_at("anthropic/claude-opus-5-5", 0).unwrap();
        assert_eq!(prefixed.input_per_million, 4.0);
        let openai = builtin_price_at("openai/gpt-6.2-sol", 0).unwrap();
        assert_eq!(openai.input_per_million, 2.0);
        assert_eq!(openai.cached_input_per_million, Some(0.1));
        assert!(builtin_price_at("unknown-local-model", 0).is_none());
        assert!(builtin_price_at("gpt-4o-unknown", 0).is_none());
        assert!(builtin_price_at("local/gpt-4o", 0).is_none());
    }

    #[test]
    fn deepseek_prices_switch_between_off_peak_and_peak() {
        // 2026-12-21 is a Monday. 02:00 UTC is peak, 11:00 UTC is off-peak.
        let monday_02 = 1_797_818_400;
        let monday_11 = 1_797_850_800;
        assert!(deepseek_peak_at(monday_02));
        assert!(!deepseek_peak_at(monday_11));
        let peak = builtin_price_at("deepseek-flash", monday_02).unwrap();
        assert_eq!(peak.input_per_million, 0.3);
        assert_eq!(peak.output_per_million, 1.2);
        assert_eq!(peak.cached_input_per_million, Some(0.006));
        let off_peak = builtin_price_at("deepseek-flash", monday_11).unwrap();
        assert_eq!(off_peak.input_per_million, 0.15);
        assert_eq!(off_peak.output_per_million, 0.6);
        assert_eq!(off_peak.cached_input_per_million, Some(0.003));
        let pro = builtin_price_at("deepseek-v4-pro", monday_11).unwrap();
        assert_eq!(pro.input_per_million, 0.66);
        assert_eq!(pro.output_per_million, 1.98);
    }

    #[test]
    fn config_overrides_and_cost_formatting() {
        let mut prices = std::collections::BTreeMap::new();
        prices.insert(
            "deepseek-flash".to_owned(),
            Price {
                input_per_million: 1.0,
                output_per_million: 2.0,
                ..Price::default()
            },
        );
        let resolved = resolve_price(&prices, "conn", "deepseek-flash").unwrap();
        assert_eq!(resolved.input_per_million, 1.0);
        assert_eq!(format_usd(0.0), "$0.0000");
        assert_eq!(format_usd(0.00001), "<$0.0001");
        assert_eq!(format_usd(0.01234), "$0.0123");
        assert_eq!(format_total_cost(0.0, false), "$?");
        assert_eq!(format_total_cost(0.01, false), "$0.0100+?");
    }
}
