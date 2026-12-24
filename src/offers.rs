//! The routers that Shipru knows by name, and what their models cost.

use std::time::Duration;

use serde_json::Value;

pub struct Router {
    pub name: &'static str,
    /// Its OpenAI-compatible interface. Its models are listed at `models` below it.
    pub url: &'static str,
    pub key_env: &'static str,
    /// Where each price stands in a listed model: read, written and read from a cache.
    prices: [&'static str; 3],
    /// By how much to multiply these for a price in US dollars for a million tokens.
    unit: f64,
}

pub const ROUTERS: [Router; 2] = [
    Router {
        name: "openrouter",
        url: "https://openrouter.ai/api/v1",
        key_env: "OPENROUTER_API_KEY",
        prices: ["/pricing/prompt", "/pricing/completion", "/pricing/input_cache_read"],
        unit: 1e6,
    },
    Router {
        name: "deepinfra",
        url: "https://api.deepinfra.com/v1/openai",
        key_env: "DEEPINFRA_API_KEY",
        prices: [
            "/metadata/pricing/input_tokens",
            "/metadata/pricing/output_tokens",
            "/metadata/pricing/cache_read_tokens",
        ],
        unit: 1.0,
    },
];

/// A model with its price in US dollars for a million tokens.
#[derive(Debug, Clone, PartialEq)]
pub struct Offer {
    pub model: String,
    pub input: f64,
    pub output: f64,
    pub cached: f64,
}

impl Offer {
    /// Who made it, as in `deepseek-ai/DeepSeek-V4`. The same maker has other names elsewhere.
    pub fn family(&self) -> String {
        let maker = self.model.split('/').next().unwrap_or_default().to_lowercase();
        maker.strip_suffix("-ai").unwrap_or(&maker).to_owned()
    }

    /// What to call the agent that uses it.
    pub fn agent(&self) -> String {
        let name = self.model.rsplit('/').next().unwrap_or_default().to_lowercase();
        name.replace(|other: char| !other.is_ascii_alphanumeric(), "-")
    }
}

impl Router {
    pub fn named(name: &str) -> Result<&'static Self, String> {
        let known = ROUTERS.map(|router| router.name).join(" and ");
        let found = ROUTERS.iter().find(|router| router.name == name);
        found.ok_or(format!(
            "{name} is no router that Shipru knows by name. Those are {known}. For another, see [router] in \
             shipru.example.toml"
        ))
    }

    /// Every model that is paid by the token.
    pub fn offers(&self) -> Result<Vec<Offer>, String> {
        let wrong = |error| format!("the models of {} can't be listed: {error}", self.name);
        let agent = ureq::Agent::config_builder()
            .timeout_global(Some(Duration::from_secs(30)))
            .build()
            .new_agent();
        let list = agent.get(format!("{}/models", self.url)).call();
        let list = list.and_then(|mut answer| answer.body_mut().read_json());
        Ok(self.read(&list.map_err(wrong)?))
    }

    fn read(&self, list: &Value) -> Vec<Offer> {
        let price = |model: &Value, place: &str| {
            let price = model.pointer(place)?;
            // OpenRouter writes numbers as text.
            let price = price.as_f64().or_else(|| price.as_str()?.parse().ok())?;
            // Cents have no exact form in binary, so what is left of that is cut off.
            Some((price * self.unit * 1e6).round() / 1e6)
        };
        let offer = |model: &Value| {
            let [input, output, cached] = self.prices.map(|place| price(model, place));
            Some(Offer {
                model: model["id"].as_str()?.to_owned(),
                input: input?,
                output: output?,
                // Without a price of its own it costs what the rest does.
                cached: cached.or(input)?,
            })
        };
        list["data"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(offer)
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn a_price_that_is_a_million_times_too_low_or_a_model_taken_for_another_family() {
        let [openrouter, deepinfra] = &ROUTERS;
        let list = json!({"data": [
            {"id": "openai/gpt-4", "pricing": {"prompt": "0.00003", "completion": "0.00006"}},
            {"id": "no/price"},
        ]});
        let offer = Offer {
            model: "openai/gpt-4".into(),
            input: 30.0,
            output: 60.0,
            cached: 30.0,
        };
        assert_eq!(openrouter.read(&list), [offer]);
        let list = json!({"data": [{"id": "deepseek-ai/DeepSeek-V3.1", "metadata": {
            "pricing": {"input_tokens": 0.25, "output_tokens": 0.949_999_999_999_9, "cache_read_tokens": 0.13}
        }}]});
        let offers = deepinfra.read(&list);
        assert_eq!(
            [offers[0].input, offers[0].output, offers[0].cached],
            [0.25, 0.95, 0.13]
        );
        assert_eq!(
            (offers[0].family(), offers[0].agent()),
            ("deepseek".into(), "deepseek-v3-1".into())
        );
    }

    #[test]
    #[ignore = "it asks the routers themselves"]
    fn a_router_that_lists_its_models_in_another_form() {
        for router in &ROUTERS {
            let offers = router.offers().unwrap();
            let sound = offers
                .iter()
                .filter(|offer| offer.output > 0.05 && offer.output < 1000.0);
            assert!(sound.count() > 10, "{}: {offers:?}", router.name);
        }
    }
}
