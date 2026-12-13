#!/bin/sh
sed -i 's/"Hello, " + name/"Hello, " + name + "!"/' greet.py
python3 greet.py > out.txt
