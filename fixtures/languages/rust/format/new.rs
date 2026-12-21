// formatted
pub struct UserService {
    db: Database,
}

impl UserService {
    pub fn fetch_user(&self, id: &str) -> Option<User> {
        self.db.find(id)
    }

    pub fn save_user(&self, user: User) {
        self.db.save(user);
    }

    pub fn delete_user(&self, id: &str) {
        self.db.delete(id);
    }
}
