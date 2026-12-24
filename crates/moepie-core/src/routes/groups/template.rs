use super::*;
impl Snapshot {
    pub fn templates(
        &self,
        prices: &BTreeMap<String, (f64, bool)>,
        deciders: &[String],
    ) -> Vec<Template> {
        todo!()
    }
    pub fn add_template(&self, t: Template, name: &str) -> Result<Config, Error> {
        todo!()
    }
}
