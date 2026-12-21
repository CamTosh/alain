import { retryPayment } from "../src/retry";

test("retries a payment", () => {
  retryPayment(10, 2);
});
