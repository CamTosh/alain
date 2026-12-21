// formatted
export class UserService {
  constructor(db) {
    this.db = db;
  }

  async fetchUser(id) {
    return this.db.find(id);
  }

  async saveUser(user) {
    await this.db.save(user);
  }

  async deleteUser(id) {
    await this.db.delete(id);
  }
}
