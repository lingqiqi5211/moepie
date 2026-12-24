use super::*;
impl Snapshot {
    pub fn member_effort<'a>(&self, id: &'a str) -> (&'a str, String) {
        todo!()
    }
    pub fn can_fast(&self, provider: &str, model: &str) -> bool {
        todo!()
    }
}
impl Group {
    pub fn policy(&self, defaults: &Defaults) -> Policy {
        todo!()
    }
    pub fn picked(&self) -> &str {
        todo!()
    }
    pub fn live(&self) -> &[Rule] {
        todo!()
    }
    pub fn weight(&self, id: &str) -> i32 {
        todo!()
    }
    pub fn rename_member(&mut self, from: &str, to: &str) {
        todo!()
    }
}
impl Member {
    pub fn spelled(&self) -> String {
        todo!()
    }
    pub fn homed(&self, path: &[String]) -> Option<Self> {
        todo!()
    }
    pub fn below(&self, depth: usize) -> Option<Self> {
        todo!()
    }
    pub fn member_in(&self, id: &str) -> Option<&Self> {
        todo!()
    }
}
