<?php

class UserService
{
    public function __construct(private Database $db) {}

    public function getUser(string $id): ?User
    {
        return $this->db->find($id);
    }

    public function saveUser(User $user, bool $audit = false): void
    {
        $this->db->save($user);
        if ($audit) {
            $this->db->audit($user);
        }
    }

    public function listUsers(): array
    {
        return $this->db->list();
    }
}
