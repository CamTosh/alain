class UserService {
    User GetUser(string id) {
        return db.Find(id);
    }

    void SaveUser(User user, bool audit) {
        db.Save(user);
        if (audit) db.Audit(user);
    }

    void ListUsers() {
        db.List();
    }
}
