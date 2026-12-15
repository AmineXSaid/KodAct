#!/bin/sh
python3 - <<'PY'
syms = """H He Li Be B C N O F Ne Na Mg Al Si P S Cl Ar K Ca Sc Ti V Cr Mn Fe Co Ni Cu Zn Ga Ge As Se Br Kr
Rb Sr Y Zr Nb Mo Tc Ru Rh Pd Ag Cd In Sn Sb Te I Xe Cs Ba La Ce Pr Nd Pm Sm Eu Gd Tb Dy Ho Er Tm Yb Lu
Hf Ta W Re Os Ir Pt Au Hg Tl Pb Bi Po At Rn Fr Ra Ac Th Pa U Np Pu Am Cm Bk Cf Es Fm Md No Lr Rf Db Sg
Bh Hs Mt Ds Rg Cn Nh Fl Mc Lv Ts Og""".split()
assert len(syms) == 118
with open("elements.md", "w") as f:
    f.write("| # | Symbol | Name |\n| --- | --- | --- |\n")
    for i, s in enumerate(syms, 1):
        f.write(f"| {i} | {s} | element {i} |\n")
PY
