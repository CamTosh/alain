struct User { int id; };

int get_user(int id) {
    return id;
}

int save_user(int id, int audit) {
    if (audit) {
        return id + 1;
    }
    return id;
}

int list_users(void) {
    return 0;
}
