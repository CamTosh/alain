export function retryPayment(amount: number, attempts: number, currency: string) {
  return amount + attempts;
}

export function chargeCard(amount: number) {
  return retryPayment(amount, 3);
}
