use super::*;
impl Snapshot {
    pub fn save(&self, g: Group) -> Result<Config, Error> {
        todo!()
    }
    pub fn rename(&self, from: &str, to: &str) -> Result<Config, Error> {
        todo!()
    }
    pub fn delete(&self, ids: &[String]) -> Result<Config, Error> {
        todo!()
    }
    pub fn copy(&self, id: &str, name: &str) -> Result<Config, Error> {
        todo!()
    }
    pub fn set_order(&self, ids: &[String]) -> Result<Config, Error> {
        todo!()
    }
    pub fn set_auto(&self, on: bool) -> Result<Config, Error> {
        todo!()
    }
}
impl Config {
    pub fn show(&mut self, id: &str) {
        todo!()
    }
    pub fn switch(&mut self, id: &str, on: bool) -> Result<(), Error> {
        todo!()
    }
    pub fn pick(&mut self, id: &str, pick: &str) -> Result<(), Error> {
        todo!()
    }
    pub fn set_skip(&mut self, ids: &[String]) {
        todo!()
    }
    pub fn mirror_order(&mut self, ids: &[String]) {
        todo!()
    }
}
