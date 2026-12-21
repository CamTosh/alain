export interface User { id: string; name: string; }

export class UserService {
  constructor(private readonly db: Database) {}

  async getUser(id: string): Promise<User> {
    return this.db.find(id);
  }

  async saveUser(user: User, audit: boolean): Promise<void> {
    await this.db.save(user);
    if (audit) await this.db.audit(user);
  }

  async listUsers(): Promise<User[]> {
    return this.db.list();
  }
}
