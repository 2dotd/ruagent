//! Port of docker-agent `pkg/modelsdev/catalog_cost.go`.

use std::borrow::Cow;

use super::types::Cost;
use super::Id;

impl Cost {
    /// Go `forModel`: corrects Vercel's long-context threshold for the
    /// models whose catalogue entry names the first long-context token
    /// (272,001) where `rates_for` expects an exclusive threshold.
    pub(super) fn for_model(&self, id: &Id) -> Cow<'_, Cost> {
        if id.provider != "vercel"
            || (id.model != "openai/gpt-6-astra" && id.model != "openai/gpt-6-astra-fast")
        {
            return Cow::Borrowed(self);
        }
        let mut out: Option<Cost> = None;
        for (i, tier) in self.tiers.iter().enumerate() {
            if tier.tier.r#type != "context" || tier.tier.size != 272_001 {
                continue;
            }
            out.get_or_insert_with(|| self.clone()).tiers[i].tier.size = 272_000;
        }
        match out {
            Some(c) => Cow::Owned(c),
            None => Cow::Borrowed(self),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::super::new_id;
    use super::super::types::{CostTier, Rates, TierSpec};
    use super::*;

    #[test]
    fn test_catalog_cost_correction_scope() {
        for (provider, model, dimension, size) in [
            ("vercel", "openai/gpt-6-astra", "context", 272_000),
            ("vercel", "openai/gpt-6-astra", "context", 200_000),
            ("vercel", "openai/gpt-6-astra", "other", 272_001),
            ("openai", "gpt-6-astra", "context", 272_001),
            ("vercel", "openai/gpt-5.6-luna", "context", 272_001),
        ] {
            let id = new_id(provider, model);
            let cost = Cost {
                input: 10.0,
                tiers: vec![CostTier {
                    rates: Rates {
                        input: 20.0,
                        ..Default::default()
                    },
                    tier: TierSpec {
                        r#type: dimension.into(),
                        size,
                    },
                }],
                ..Default::default()
            };
            assert!(
                matches!(cost.for_model(&id), Cow::Borrowed(c) if std::ptr::eq(c, &cost)),
                "{provider}/{model} {dimension} {size}"
            );
        }
        // Go's nil receiver: an absent cost stays absent.
        let missing: Option<&Cost> = None;
        assert!(missing
            .map(|c| c.for_model(&new_id("vercel", "openai/gpt-6-astra")))
            .is_none());
    }

    #[test]
    fn astra_threshold_is_corrected_without_mutating_the_catalogue() {
        let cost = Cost {
            tiers: vec![CostTier {
                tier: TierSpec {
                    r#type: "context".into(),
                    size: 272_001,
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let got = cost.for_model(&new_id("vercel", "openai/gpt-6-astra-fast"));
        assert!(matches!(got, Cow::Owned(_)));
        assert_eq!(272_000, got.tiers[0].tier.size);
        assert_eq!(272_001, cost.tiers[0].tier.size);
    }
}
