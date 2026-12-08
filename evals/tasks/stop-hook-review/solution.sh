#!/bin/sh
sed -i 's|sum(values) // len(values)|sum(values) / len(values)|' calc.py
