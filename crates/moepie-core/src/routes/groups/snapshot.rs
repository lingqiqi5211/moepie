use super::*;
impl Snapshot {
    pub fn build(inputs: Inputs, config: Config) -> Self {
        todo!()
    }
    pub fn config(&self) -> &Config {
        todo!()
    }
    pub fn groups(&self) -> &[Arc<Group>] {
        todo!()
    }
    pub fn entries(&self) -> &[GroupEntry] {
        todo!()
    }
    pub fn find(&self, id: &str) -> Option<(&Group, &[Member])> {
        todo!()
    }
    pub fn disabled(&self, id: &str) -> Option<&Group> {
        todo!()
    }
    pub fn members_of(&self, group: &Group) -> Vec<Member> {
        todo!()
    }
    pub fn fallbacks(&self, provider: &str) -> Vec<Member> {
        todo!()
    }
    pub fn groups_after(&self, id: &str) -> Vec<String> {
        todo!()
    }
    pub fn unlisted(&self, id: &str) -> &[String] {
        todo!()
    }
}
