// formatted
package service

type UserService struct {
	db Database
}

func (s *UserService) FetchUser(id string) *User {
	return s.db.Find(id)
}

func (s *UserService) SaveUser(user *User) {
	s.db.Save(user)
}

func (s *UserService) DeleteUser(id string) {
	s.db.Delete(id)
}
