pub struct UserService {
    db: Database,
}

impl UserService {
    pub fn get_user(&self, id: &str) -> Option<User> {
        self.db.find(id)
    }

    pub fn save_user(&self, user: User, audit: bool) {
        self.db.save(user);
        if audit {
            self.db.audit(user);
        }
    }

    pub fn list_users(&self) -> Vec<User> {
        self.db.list()
    }
}
