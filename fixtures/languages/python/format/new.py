# formatted
class UserService:
    def __init__(self, db):
        self.db = db

    def fetch_user(self, user_id):
        return self.db.find(user_id)

    def save_user(self, user):
        self.db.save(user)

    def delete_user(self, user_id):
        self.db.delete(user_id)
