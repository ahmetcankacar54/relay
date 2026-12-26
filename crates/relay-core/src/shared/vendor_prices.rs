//! What the tokens of Codex and Antigravity would cost on the APIs of the companies whose models
//! they run: OpenAI's and Google's standard list prices, hand-maintained like
//! [`model_prices`](super::model_prices), which prices Anthropic's.

use super::model_prices::{self, ResponseUsage};

/// Where the prices are from; checked when `model_prices::PRICES_CHECKED` says.
pub const OPENAI_PRICES: &str = "https://developers.openai.com/api/docs/pricing";
pub const GOOGLE_PRICES: &str = "https://ai.google.dev/gemini-api/docs/pricing";

/// USD per million tokens.
#[derive(Debug, Clone, Copy, PartialEq)]
struct Rates {
    input: f64,
    cached: f64,
    write: f64,
    output: f64,
}

struct Price {
    model: &'static str,
    rates: Rates,
    /// A prompt above so many tokens is charged at these rates, all of it.
    long: Option<(f64, Rates)>,
    /// Before this date it cost this.
    before: Option<(&'static str, Rates)>,
}

const fn rates(input: f64, cached: f64, write: f64, output: f64) -> Rates {
    Rates {
        input,
        cached,
        write,
        output,
    }
}

const fn price(model: &'static str, rates: Rates) -> Price {
    Price {
        model,
        rates,
        long: None,
        before: None,
    }
}

/// OpenAI charges a prompt above 272,000 tokens twice the input rates and 1.5 times the output's.
const fn openai(model: &'static str, short: Rates) -> Price {
    Price {
        long: Some((
            272_000.0,
            rates(
                short.input * 2.0,
                short.cached * 2.0,
                short.write * 2.0,
                short.output * 1.5,
            ),
        )),
        ..price(model, short)
    }
}

const fn until(day: &'static str, earlier: Rates, now: Price) -> Price {
    Price {
        before: Some((day, earlier)),
        ..now
    }
}

const FLASH: Rates = rates(1.5, 0.15, 1.5, 7.5);
const FLASH_2026: Rates = rates(0.75, 0.075, 0.75, 3.75);

/// Where the list names no price for writing to the cache, a write is input like any other.
const PRICES: &[Price] = &[
    openai("gpt-6.3-astra", rates(8.0, 0.4, 10.0, 40.0)),
    openai("gpt-6.2-astra", rates(8.0, 0.4, 10.0, 40.0)),
    openai("gpt-6-astra", rates(10.0, 1.0, 12.5, 50.0)),
    openai("gpt-6.2-sol", rates(2.0, 0.1, 2.5, 10.0)),
    openai("gpt-6.1-sol", rates(2.0, 0.1, 2.5, 10.0)),
    openai("gpt-6-sol", rates(2.0, 0.2, 2.5, 10.0)),
    openai("gpt-6.1-terra", rates(1.0, 0.05, 1.25, 5.0)),
    openai("gpt-6-luna", rates(0.1, 0.01, 0.125, 0.5)),
    openai("gpt-5.6-sol", rates(5.0, 0.5, 6.25, 30.0)),
    openai("gpt-5.6-terra", rates(2.0, 0.2, 2.5, 12.0)),
    openai("gpt-5.6-luna", rates(0.2, 0.02, 0.25, 1.2)),
    openai("gpt-5.5", rates(5.0, 0.5, 5.0, 30.0)),
    openai("gpt-5.4", rates(2.5, 0.25, 2.5, 15.0)),
    price("gpt-5.4-mini", rates(0.75, 0.075, 0.75, 4.5)),
    price("gpt-5.4-nano", rates(0.2, 0.02, 0.2, 1.25)),
    price("gpt-5.3-codex", rates(1.75, 0.175, 1.75, 14.0)),
    price("gpt-5.2", rates(1.75, 0.175, 1.75, 14.0)),
    price("gpt-5.1", rates(1.25, 0.125, 1.25, 10.0)),
    // The check Codex runs on its own steps: OpenAI charges nothing for it.
    price("codex-auto-review", rates(0.0, 0.0, 0.0, 0.0)),
    price("gemini-4-neon", rates(3.0, 0.15, 3.0, 15.0)),
    price("gemini-4-hydrogen", rates(1.5, 0.075, 1.5, 7.5)),
    until(
        "2026-12-01",
        rates(2.0, 0.1, 2.0, 10.0),
        price("gemini-4-argon", rates(4.0, 0.2, 4.0, 20.0)),
    ),
    until(
        "2026-12-01",
        rates(2.0, 0.1, 2.0, 10.0),
        price("gemini-4-carbon", rates(4.0, 0.2, 4.0, 20.0)),
    ),
    price("gemini-helium", rates(1.5, 0.075, 1.5, 7.5)),
    until("2027-01-01", FLASH_2026, price("gemini-3.8-flash", FLASH)),
    until("2027-01-01", FLASH_2026, price("gemini-3.7-flash", FLASH)),
    until("2027-01-01", FLASH_2026, price("gemini-3.6-flash", FLASH)),
    price("gemini-3.5-flash", rates(1.5, 0.15, 1.5, 9.0)),
    price("gemini-3.5-flash-lite", rates(0.3, 0.03, 0.3, 2.5)),
    Price {
        long: Some((200_000.0, rates(4.0, 0.4, 4.0, 18.0))),
        ..price("gemini-3.1-pro", rates(2.0, 0.2, 2.0, 12.0))
    },
    price("gemini-3.1-flash-lite", rates(0.25, 0.025, 0.25, 1.5)),
];

/// A model's id without its release: a trailing `-2026-10-12`, `-20261012` or `-preview`.
fn bare(model: &str) -> &str {
    let model = model.strip_suffix("-preview").unwrap_or(model);
    let dated = |digits: &str, shape: &[u8]| {
        digits.len() == shape.len()
            && digits.bytes().zip(shape).all(|(c, like)| match like {
                b'0' => c.is_ascii_digit(),
                like => c == *like,
            })
    };
    [&b"-0000-00-00"[..], b"-00000000"]
        .iter()
        .find_map(|shape| {
            let at = model.len().checked_sub(shape.len())?;
            dated(model.get(at..)?, shape).then(|| &model[..at])
        })
        .unwrap_or(model)
}

/// What an answer of `day` (`YYYY-MM-DD`) would cost in USD: its input, output, cache writes and
/// cached input, with `prompt` tokens sent in all. None for a model with no price.
pub fn response_cost(model: &str, day: &str, prompt: f64, usage: &[f64; 4]) -> Option<f64> {
    let [input, output, write, cached] = *usage;
    if model.starts_with("claude-") {
        return model_prices::response_cost(
            model,
            &ResponseUsage {
                input,
                output,
                cache_write: write,
                cache_read: cached,
                ..ResponseUsage::default()
            },
        );
    }
    let model = bare(model);
    let price = PRICES.iter().find(|price| price.model == model)?;
    let rates = match (price.before, price.long) {
        (Some((changed, earlier)), _) if day < changed => earlier,
        (_, Some((above, long))) if prompt > above => long,
        _ => price.rates,
    };
    Some(
        (input * rates.input + cached * rates.cached + write * rates.write + output * rates.output)
            / 1e6,
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    const MILLION: [f64; 4] = [1e6, 1e6, 1e6, 1e6];

    fn cost(model: &str, day: &str, prompt: f64) -> Option<f64> {
        response_cost(model, day, prompt, &MILLION).map(|usd| (usd * 1e6).round() / 1e6)
    }

    #[test]
    fn an_answer_costs_what_the_makers_list_says() {
        assert_eq!(cost("gpt-6.3-astra", "2026-12-20", 0.0), Some(58.4));
        assert_eq!(
            cost("gpt-6.2-sol-2026-12-01", "2026-12-20", 0.0),
            Some(14.6)
        );
        assert_eq!(cost("gemini-4-neon", "2026-12-20", 0.0), Some(21.15));
        assert_eq!(
            cost("gemini-3.1-pro-preview", "2026-12-20", 0.0),
            Some(16.2)
        );
        assert_eq!(cost("codex-auto-review", "2026-12-20", 0.0), Some(0.0));
        // Antigravity runs Claude too.
        assert_eq!(cost("claude-opus-5-5", "2026-12-20", 0.0), Some(29.2));
        assert_eq!(cost("gpt-oss-120b", "2026-12-20", 0.0), None);
        assert_eq!(cost("unknown", "2026-12-20", 0.0), None);
    }

    #[test]
    fn a_long_prompt_costs_more_and_a_price_that_changed_goes_by_the_day() {
        assert_eq!(cost("gpt-6.3-astra", "2026-12-20", 272_000.0), Some(58.4));
        assert_eq!(cost("gpt-6.3-astra", "2026-12-20", 272_001.0), Some(96.8));
        assert_eq!(cost("gemini-3.1-pro", "2026-12-20", 200_001.0), Some(26.4));
        assert_eq!(cost("gemini-4-carbon", "2026-11-30", 0.0), Some(14.1));
        assert_eq!(cost("gemini-4-carbon", "2026-12-01", 0.0), Some(28.2));
        assert_eq!(cost("gemini-3.8-flash", "2026-12-31", 0.0), Some(5.325));
        assert_eq!(cost("gemini-3.8-flash", "2027-01-01", 0.0), Some(10.65));
    }
}
