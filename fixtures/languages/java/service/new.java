class UserService {
    User getUser(String id) {
        return db.find(id);
    }

    void saveUser(User user, boolean audit) {
        db.save(user);
        if (audit) db.audit(user);
    }

    void listUsers() {
        db.list();
    }
}
