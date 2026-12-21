<?php
// formatted

class UserService
{
    public function __construct(private Database $db) {}

    public function fetchUser(string $id): ?User
    {
        return $this->db->find($id);
    }

    public function saveUser(User $user): void
    {
        $this->db->save($user);
    }

    public function deleteUser(string $id): void
    {
        $this->db->delete($id);
    }
}
