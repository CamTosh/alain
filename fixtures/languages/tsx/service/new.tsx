export interface User { id: string; name: string; }

export function AccountCard({ user }: { user: User }) {
  return <div>{user.name}</div>;
}
