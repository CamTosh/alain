export class UserService {
  constructor(db) {
    this.db = db;
  }

  async getUser(id) {
    return this.db.find(id);
  }

  async saveUser(user, audit) {
    await this.db.save(user);
    if (audit) await this.db.audit(user);
  }

  async listUsers() {
    return this.db.list();
  }
}
