import os

environment = os.environ["APP_ENV"]
api = {"local": "http://localhost:8080", "staging": "https://staging.example.com"}
print(f"Shop API ({environment})   {api[environment]}")
