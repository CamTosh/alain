import { retryPayment } from "./retry";

export function bill(amount: number) {
  return retryPayment(amount, 4);
}
