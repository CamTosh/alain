// formatted
export interface User { id: string; name: string; }

export class UserService {
  constructor(private readonly db: Database) {}

  async fetchUser(id: string): Promise<User> {
    return this.db.find(id);
  }

  async saveUser(user: User): Promise<void> {
    await this.db.save(user);
  }

  async deleteUser(id: string): Promise<void> {
    await this.db.delete(id);
  }
}
