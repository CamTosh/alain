class UserService {
public:
    User getUser(int id) { return db.find(id); }
    void saveUser(User user, bool audit) {
        db.save(user);
        if (audit) db.audit(user);
    }
    void listUsers() { db.list(); }
};
