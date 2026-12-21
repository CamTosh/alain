/* formatted */
class UserService {
public:
    User fetchUser(int id) { return db.find(id); }
    void saveUser(User user) { db.save(user); }
    void deleteUser(int id) { db.remove(id); }
};
