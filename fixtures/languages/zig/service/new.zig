pub const UserService = struct {
    pub fn getUser(self: *UserService, id: i32) i32 {
        _ = self;
        return id;
    }

    pub fn saveUser(self: *UserService, user: User, audit: bool) void {
        _ = self;
        _ = user;
        _ = audit;
    }

    pub fn listUsers(self: *UserService) void {
        _ = self;
    }
};
