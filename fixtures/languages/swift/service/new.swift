class UserService {
    func getUser(_ id: String) -> User {
        return db.find(id)
    }

    func saveUser(_ user: User, audit: Bool) {
        db.save(user)
        if audit { db.audit(user) }
    }

    func listUsers() {
        db.list()
    }
}
