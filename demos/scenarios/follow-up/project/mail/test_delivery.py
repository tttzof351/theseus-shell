import time
from unittest.mock import Mock


def deliver(send):
    try:
        send()
    except TimeoutError:
        print("Timeout. Retrying in 5 seconds...")
        time.sleep(5)
        send()


send = Mock(side_effect=[TimeoutError, None])
print("Testing delivery with a mock mail server")
deliver(send)
assert send.call_count == 2
print("PASS: delivered on the second attempt")
