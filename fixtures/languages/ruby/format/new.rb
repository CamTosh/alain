# formatted
class UserService
  def initialize(db)
    @db = db
  end

  def fetch_user(id)
    @db.find(id)
  end

  def save_user(user)
    @db.save(user)
  end

  def delete_user(id)
    @db.delete(id)
  end
end
