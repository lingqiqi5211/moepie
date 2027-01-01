use super::*;

impl Host {
    pub(super) async fn warm_from_cache(
        &self,
        ask: &Authorized,
        before: Option<maintenance::WarmObservation>,
        stop: Option<Stop>,
    ) -> Result<(), Error> {
        if let Some(before) = before {
            let ready = self.checkout(ask).await?;
            let limits = self.quotas.warm_limits(&ready.checkout);
            if !limits.is_empty() {
                let ready = self.ready(ask, None).await?;
                self.warm(ask, ready, (limits, before), stop).await?;
            }
        }
        Ok(())
    }

    pub(super) async fn warm(
        &self,
        ask: &Authorized,
        ready: Ready,
        (limits, before): (
            Vec<moepie_core::allowance::Limit>,
            maintenance::WarmObservation,
        ),
        stop: Option<Stop>,
    ) -> Result<(), Error> {
        let ready = self.still_current(ask, &ready).await?;
        let rt = self.runtime.clone();
        let user = ask.user.clone();
        let signal = stop.clone();
        let plan = blocking(move || {
            let settings = Settings::read(&rt.root).map_err(storage)?;
            if !settings.warms(&user) || stopping(signal.as_ref()) {
                return Ok(None);
            }
            let now = rt.clock.now();
            let state = WarmState::new(&rt.root);
            let plan = state.plan_observed(before, &limits, &settings, (now, rt.zone()));
            Ok(Some((settings, plan)))
        })
        .await?;
        let Some((settings, plan)) = plan else {
            return Ok(());
        };
        let rt = self.runtime.clone();
        if !plan.is_due() {
            return blocking(move || {
                WarmState::new(&rt.root)
                    .reserve(plan)
                    .map(drop)
                    .map_err(storage)
            })
            .await;
        }
        let frame = self.runtime.pin();
        let Some(model) = warm_model(ask, &frame, self.runtime.clock.now()) else {
            return Ok(());
        };
        let mut model_scope = ask.clone();
        model_scope.model = Some(model.model.id.clone());
        let (selection, _) =
            until_stop(self.models.selection(&ready, &model.upstream), stop.clone()).await?;
        let request = warm_request(&ready, model, &selection.prompt)?;
        self.still_current(&model_scope, &ready).await?;
        let attempt =
            blocking(move || WarmState::new(&rt.root).reserve(plan).map_err(storage)).await?;
        let Some(attempt) = attempt else {
            return Ok(());
        };
        let current = self.still_current(&model_scope, &ready).await;
        let allowed = self
            .maintenance_settings()
            .await
            .is_ok_and(|s| s == settings);
        let success = if current.is_err() || !allowed || stopping(stop.as_ref()) {
            None
        } else {
            let (status, body) =
                send(&ready, request, Instant::now() + TIMEOUT, stop.clone()).await?;
            if quota::rejected(&(status, body.clone())) {
                let _ = until_stop(self.rejected(&ready.checkout, &body), stop).await;
            }
            Some((200..300).contains(&status))
        };
        let rt = self.runtime.clone();
        blocking(move || {
            WarmState::new(&rt.root)
                .finish(attempt, success)
                .map_err(storage)
        })
        .await?;
        if success == Some(true) {
            let fresh = self.still_current(&model_scope, &ready).await?;
            self.quotas.restarted(&fresh.checkout, Instant::now(), None);
        }
        Ok(())
    }
}
