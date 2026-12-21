class UserService
  def initialize(db)
    @db = db
  end

  def get_user(id)
    @db.find(id)
  end

  def save_user(user, audit = false)
    @db.save(user)
    @db.audit(user) if audit
  end

  def list_users
    @db.list
  end
end
