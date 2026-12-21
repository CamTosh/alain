// formatted
pub const UserService = struct {
    pub fn fetchUser(self: *UserService, id: i32) i32 {
        _ = self;
        return id;
    }

    pub fn saveUser(self: *UserService, user: User) void {
        _ = self;
        _ = user;
    }

    pub fn deleteUser(self: *UserService, id: i32) void {
        _ = self;
        _ = id;
    }
};
