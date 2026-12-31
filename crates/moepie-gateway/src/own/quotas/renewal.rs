use crate::{Services, live::Frame, plan};
use moepie_core::{
    accounts::AccountKey,
    quotas::{Card, SeatRead},
    routes::Strategy,
};

/// Key and account-wide readings share the same store and renewal rules,
/// whether they came from a routed request or an explicit quota read.
pub(crate) enum Meter<'a> {
    Key(&'a AccountKey, &'a str),
    Account(&'a AccountKey, &'a str),
}

impl Meter<'_> {
    pub(crate) fn record(self, services: &Services, frame: &Frame, card: Card, context: SeatRead) {
        let (seat, tag) = match self {
            Self::Key(seat, tag) | Self::Account(seat, tag) => (seat, tag),
        };
        let Some(p) = frame.generation.providers.get(&seat.provider) else {
            return;
        };
        let strategy =
            Strategy::builtin(&plan::setting::<String>(p, "routing")).unwrap_or(Strategy::Smart);
        let now = context.now;
        let named = !card.user.is_empty();
        let Some(change) =
            services
                .quotas
                .observe_key((seat, tag), card, context, strategy.spent_share())
        else {
            return;
        };
        // A named team's window cannot be attributed to the provider's keys.
        if named && matches!(self, Self::Account(..)) {
            return;
        }
        services.with(|rests, _| {
            for key in p.enabled_keys(now) {
                if matches!(self, Self::Key(..)) && key.id != seat.id {
                    continue;
                }
                let route = format!("{}#{}", p.id, key.id);
                if change.shortened {
                    rests.renewed("", &route, false, now);
                }
                if change.restarted {
                    rests.renewed("", &route, true, now);
                }
            }
        });
    }
}
