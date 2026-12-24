use super::*;
impl Rule {
    pub fn uses(&self) -> Vec<String> {
        todo!()
    }
    pub fn without(&self, id: &str) -> Option<Self> {
        todo!()
    }
    pub fn conditions(&self) -> Vec<String> {
        todo!()
    }
    pub fn matches(&self, q: &RuleRequest) -> bool {
        todo!()
    }
    pub fn matches_besides_intent(&self, q: &RuleRequest) -> bool {
        todo!()
    }
    pub fn pauses(&self, q: &RuleRequest) -> bool {
        todo!()
    }
}
impl Group {
    pub fn ruled(&self) -> bool {
        todo!()
    }
    pub fn match_rule(&self, q: &RuleRequest) -> Option<usize> {
        todo!()
    }
    pub fn then_uses(&self, q: &RuleRequest, start: usize, skip: &[String]) -> Vec<String> {
        todo!()
    }
    pub fn intents(&self, q: &RuleRequest) -> Vec<String> {
        todo!()
    }
    pub fn paused_out(&self, ms: &[Member], q: &RuleRequest) -> (Vec<Member>, Vec<Paused>) {
        todo!()
    }
    pub fn pauses_by_folder(&self, ms: &[Member]) -> bool {
        todo!()
    }
}
