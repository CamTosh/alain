// formatted
class UserService {
    User fetchUser(String id) {
        return db.find(id);
    }

    void saveUser(User user) {
        db.save(user);
    }

    void deleteUser(String id) {
        db.delete(id);
    }
}
