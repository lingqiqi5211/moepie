use super::*;
impl GroupFile {
    pub fn create(path: &Path) -> Result<Self, Error> {
        todo!()
    }
    pub fn open(path: &Path) -> Result<Self, Error> {
        todo!()
    }
    pub fn snapshot(&self) -> Arc<Config> {
        todo!()
    }
    pub fn reload(&self) -> Result<Arc<Config>, Error> {
        todo!()
    }
    pub fn replace(&self, revision: &str, next: Config) -> Result<Arc<Config>, Error> {
        todo!()
    }
}
impl Config {
    pub fn revision(&self) -> String {
        todo!()
    }
}
