#!/bin/sh
sed -i 's|return c \* 9 / 5 - 32|return c * 9 / 5 + 32|' temps.py
