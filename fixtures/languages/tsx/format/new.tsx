// formatted
export interface User { id: string; name: string; }

export function UserCard({ user }: { user: User }) {
  return <div>{user.name}</div>;
}
