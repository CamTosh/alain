// formatted
class UserService {
    func fetchUser(_ id: String) -> User {
        return db.find(id)
    }

    func saveUser(_ user: User) {
        db.save(user)
    }

    func deleteUser(_ id: String) {
        db.delete(id)
    }
}
