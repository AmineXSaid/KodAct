#!/bin/sh
cat > AUDIT.md <<'MD'
# Audit

AUDIT: shop/cart.py:3 high the loop skips the first price
AUDIT: shop/tax.py:2 high returns the tax alone, not the amount with tax
AUDIT: shop/stock.py clean
MD
