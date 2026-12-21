package service

type UserService struct {
	db Database
}

func (s *UserService) GetUser(id string) *User {
	return s.db.Find(id)
}

func (s *UserService) SaveUser(user *User, audit bool) {
	s.db.Save(user)
	if audit {
		s.db.Audit(user)
	}
}

func (s *UserService) ListUsers() []*User {
	return s.db.List()
}
