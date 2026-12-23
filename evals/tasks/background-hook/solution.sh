echo call >> .git/hook-log
sed -i 's/i\["price"\]/i["price"] * i["qty"]/' src/cart.py
