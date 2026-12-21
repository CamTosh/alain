class UserService:
    def __init__(self, db):
        self.db = db

    def get_user(self, user_id):
        return self.db.find(user_id)

    def save_user(self, user, audit=False):
        self.db.save(user)
        if audit:
            self.db.audit(user)

    def list_users(self):
        return self.db.list()
