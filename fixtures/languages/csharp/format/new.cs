// formatted
class UserService {
    User FetchUser(string id) {
        return db.Find(id);
    }

    void SaveUser(User user) {
        db.Save(user);
    }

    void DeleteUser(string id) {
        db.Delete(id);
    }
}
