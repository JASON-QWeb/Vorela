use serde::Deserialize;
use serde_json::value::RawValue;
use std::borrow::Cow;

#[derive(Deserialize)]
pub struct SessionStatus {
    pub live: LiveStatus,
}

#[derive(Deserialize)]
pub struct LiveStatus {
    pub status: String,
    // Retain the wire digits until validation. An invalid cost must not hide an ended status.
    billed_seconds: Option<Box<RawValue>>,
    credits_cost: Option<Box<RawValue>>,
}

fn number_text(raw: &RawValue) -> Option<Cow<'_, str>> {
    let text = raw.get();
    if text.starts_with('"') {
        serde_json::from_str::<String>(text).ok().map(Cow::Owned)
    } else {
        Some(Cow::Borrowed(text))
    }
}

/// Exact nonnegative decimal as significant digits times a power of ten.
fn decimal(text: &str) -> Option<(String, i64)> {
    let text = text.trim();
    let (mantissa, exponent) = text.split_once(['e', 'E']).unwrap_or((text, "0"));
    let exponent = exponent.parse::<i64>().ok()?;
    let unsigned = mantissa.strip_prefix(['-', '+']).unwrap_or(mantissa);
    let (whole, fraction) = unsigned.split_once('.').unwrap_or((unsigned, ""));
    let digits = [whole, fraction].concat();
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let digits = digits.trim_start_matches('0');
    if digits.is_empty() {
        return Some(("0".into(), 0));
    }
    if mantissa.starts_with('-') {
        return None;
    }
    let significant = digits.trim_end_matches('0');
    let trailing = (digits.len() - significant.len()) as i64;
    let power = exponent.checked_add(trailing - fraction.len() as i64)?;
    Some((significant.to_owned(), power))
}

impl LiveStatus {
    pub fn billed_seconds(&self) -> Option<u64> {
        let text = number_text(self.billed_seconds.as_deref()?)?;
        let (digits, power) = decimal(&text)?;
        let scale = 10_u64.checked_pow(u32::try_from(power).ok()?)?;
        digits.parse::<u64>().ok()?.checked_mul(scale)
    }

    pub fn credits(&self) -> Option<f64> {
        let text = number_text(self.credits_cost.as_deref()?)?;
        let credits: f64 = text.trim().parse().ok()?;
        if !credits.is_finite() || credits < 0.0 {
            return None;
        }
        // Rust's Display and the JSON encoder can choose different shortest decimals.
        let credits = credits.abs();
        let serialized = serde_json::to_string(&credits).ok()?;
        (decimal(&text)? == decimal(&serialized)?).then_some(credits)
    }
}
