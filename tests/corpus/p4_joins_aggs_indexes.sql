CREATE TABLE dept (id INTEGER PRIMARY KEY, name TEXT NOT NULL, region TEXT)
CREATE TABLE emp (id INTEGER PRIMARY KEY, name TEXT, dept_id INTEGER, salary INTEGER, bonus REAL, active BOOLEAN)
CREATE TABLE proj (id INTEGER PRIMARY KEY, emp_id INTEGER, title TEXT, hours INTEGER)
INSERT INTO dept VALUES (1, 'dept1', 'south')
INSERT INTO dept VALUES (2, 'dept2', NULL)
INSERT INTO dept VALUES (3, 'dept3', NULL)
INSERT INTO dept VALUES (4, 'dept4', 'east')
INSERT INTO dept VALUES (5, 'dept5', 'east')
INSERT INTO dept VALUES (6, 'dept6', 'east')
INSERT INTO dept VALUES (7, 'dept7', 'north')
INSERT INTO dept VALUES (8, 'dept8', NULL)
INSERT INTO dept VALUES (9, 'dept9', NULL)
INSERT INTO dept VALUES (10, 'dept10', 'east')
INSERT INTO dept VALUES (11, 'dept11', 'north')
INSERT INTO dept VALUES (12, 'dept12', 'north')
INSERT INTO emp VALUES (1, 'zeta', 2, 30000, NULL, 0)
INSERT INTO emp VALUES (2, 'iota', 9, 34000, NULL, 1)
INSERT INTO emp VALUES (3, 'beta', 15, 87000, 1.96, 0)
INSERT INTO emp VALUES (4, 'gamma', 12, 38000, NULL, 0)
INSERT INTO emp VALUES (5, 'iota', 3, 34000, NULL, 0)
INSERT INTO emp VALUES (6, NULL, 3, 113000, 4.48, 1)
INSERT INTO emp VALUES (7, 'theta', 12, 111000, NULL, 0)
INSERT INTO emp VALUES (8, 'epsilon', 11, 49000, 2.59, 1)
INSERT INTO emp VALUES (9, 'epsilon', NULL, 92000, NULL, 1)
INSERT INTO emp VALUES (10, 'epsilon', 8, 105000, 1.51, 0)
INSERT INTO emp VALUES (11, 'beta', 10, 79000, NULL, 1)
INSERT INTO emp VALUES (12, 'lambda', 14, NULL, 0.1, 0)
INSERT INTO emp VALUES (13, 'eta', 5, 37000, 3.74, 0)
INSERT INTO emp VALUES (14, 'alpha', 10, 111000, NULL, 0)
INSERT INTO emp VALUES (15, 'lambda', 5, 69000, 0.53, 0)
INSERT INTO emp VALUES (16, 'delta', 14, NULL, 7.86, 1)
INSERT INTO emp VALUES (17, 'eta', 15, NULL, NULL, 1)
INSERT INTO emp VALUES (18, 'iota', 12, NULL, NULL, 1)
INSERT INTO emp VALUES (19, 'theta', 15, 88000, 5.61, 1)
INSERT INTO emp VALUES (20, 'zeta', 12, 71000, 5.16, 1)
INSERT INTO emp VALUES (21, 'gamma', 4, NULL, 8.94, 0)
INSERT INTO emp VALUES (22, 'gamma', 15, 90000, NULL, 1)
INSERT INTO emp VALUES (23, 'lambda', NULL, 48000, 0.62, 1)
INSERT INTO emp VALUES (24, NULL, 10, 104000, NULL, 1)
INSERT INTO emp VALUES (25, 'beta', 6, 102000, 4.04, 0)
INSERT INTO emp VALUES (26, 'theta', 9, 44000, NULL, 1)
INSERT INTO emp VALUES (27, 'eta', 1, 48000, NULL, 0)
INSERT INTO emp VALUES (28, 'kappa', NULL, NULL, NULL, 1)
INSERT INTO emp VALUES (29, 'lambda', 14, 32000, NULL, 0)
INSERT INTO emp VALUES (30, 'beta', 10, 84000, 7.13, 0)
INSERT INTO emp VALUES (31, 'beta', 2, 94000, NULL, 0)
INSERT INTO emp VALUES (32, 'mu', 4, 32000, 5.22, 0)
INSERT INTO emp VALUES (33, 'lambda', 1, 69000, 5.72, 0)
INSERT INTO emp VALUES (34, 'zeta', 14, 61000, 3.36, 0)
INSERT INTO emp VALUES (35, 'gamma', 4, 120000, NULL, 0)
INSERT INTO emp VALUES (36, 'mu', 11, 76000, NULL, 0)
INSERT INTO emp VALUES (37, 'mu', 11, 114000, 6.32, 0)
INSERT INTO emp VALUES (38, 'gamma', 7, 108000, 6.69, 1)
INSERT INTO emp VALUES (39, 'theta', 5, 105000, NULL, 0)
INSERT INTO emp VALUES (40, 'gamma', 4, 109000, 8.19, 0)
INSERT INTO emp VALUES (41, 'alpha', 9, 33000, NULL, 1)
INSERT INTO emp VALUES (42, 'eta', 5, 33000, 9.0, 1)
INSERT INTO emp VALUES (43, 'zeta', 1, 83000, NULL, 1)
INSERT INTO emp VALUES (44, 'zeta', 5, 75000, NULL, 1)
INSERT INTO emp VALUES (45, 'eta', 7, 95000, NULL, 1)
INSERT INTO emp VALUES (46, 'beta', 2, 92000, 4.11, 0)
INSERT INTO emp VALUES (47, 'delta', 3, NULL, 2.25, 1)
INSERT INTO emp VALUES (48, 'beta', 9, 111000, NULL, 1)
INSERT INTO emp VALUES (49, 'eta', NULL, 118000, 3.47, 1)
INSERT INTO emp VALUES (50, 'epsilon', 15, 47000, NULL, 1)
INSERT INTO emp VALUES (51, 'gamma', 3, 74000, 6.66, 0)
INSERT INTO emp VALUES (52, 'zeta', 4, 115000, 6.7, 1)
INSERT INTO emp VALUES (53, 'delta', 10, 117000, NULL, 1)
INSERT INTO emp VALUES (54, 'eta', 5, 86000, NULL, 0)
INSERT INTO emp VALUES (55, 'iota', 12, 109000, NULL, 0)
INSERT INTO emp VALUES (56, 'iota', 7, 107000, 2.04, 1)
INSERT INTO emp VALUES (57, 'kappa', 5, NULL, NULL, 0)
INSERT INTO emp VALUES (58, 'iota', 2, 34000, NULL, 0)
INSERT INTO emp VALUES (59, 'gamma', 14, 101000, 7.47, 0)
INSERT INTO emp VALUES (60, 'theta', 12, 88000, NULL, 1)
INSERT INTO emp VALUES (61, 'beta', 12, NULL, NULL, 0)
INSERT INTO emp VALUES (62, 'eta', 3, 117000, NULL, 1)
INSERT INTO emp VALUES (63, 'epsilon', 14, NULL, NULL, 0)
INSERT INTO emp VALUES (64, 'delta', NULL, 101000, 6.38, 0)
INSERT INTO emp VALUES (65, 'lambda', 6, 78000, 4.24, 0)
INSERT INTO emp VALUES (66, NULL, NULL, 63000, 2.85, 0)
INSERT INTO emp VALUES (67, 'mu', 15, NULL, 8.72, 0)
INSERT INTO emp VALUES (68, 'gamma', 9, 118000, NULL, 1)
INSERT INTO emp VALUES (69, 'epsilon', 10, 33000, NULL, 0)
INSERT INTO emp VALUES (70, 'beta', 12, 49000, NULL, 1)
INSERT INTO emp VALUES (71, 'lambda', 12, 30000, 8.59, 0)
INSERT INTO emp VALUES (72, 'kappa', 14, 71000, NULL, 0)
INSERT INTO emp VALUES (73, 'epsilon', 5, 55000, 3.35, 0)
INSERT INTO emp VALUES (74, 'gamma', 6, 51000, 2.41, 1)
INSERT INTO emp VALUES (75, 'kappa', 14, NULL, 6.64, 0)
INSERT INTO emp VALUES (76, NULL, 2, 73000, NULL, 1)
INSERT INTO emp VALUES (77, 'epsilon', 7, 67000, NULL, 0)
INSERT INTO emp VALUES (78, 'kappa', 5, NULL, NULL, 0)
INSERT INTO emp VALUES (79, 'eta', NULL, 45000, 6.36, 1)
INSERT INTO emp VALUES (80, 'gamma', 7, 46000, 3.12, 1)
INSERT INTO emp VALUES (81, 'delta', 9, 39000, NULL, 1)
INSERT INTO emp VALUES (82, 'mu', 13, 32000, NULL, 1)
INSERT INTO emp VALUES (83, 'delta', 14, NULL, 4.53, 1)
INSERT INTO emp VALUES (84, 'iota', 9, NULL, 3.05, 0)
INSERT INTO emp VALUES (85, 'delta', 1, NULL, 2.78, 1)
INSERT INTO emp VALUES (86, 'gamma', 10, 92000, NULL, 1)
INSERT INTO emp VALUES (87, 'alpha', 7, 102000, NULL, 1)
INSERT INTO emp VALUES (88, 'alpha', 13, 113000, 1.41, 0)
INSERT INTO emp VALUES (89, 'iota', NULL, 84000, 8.13, 0)
INSERT INTO emp VALUES (90, 'beta', 1, 76000, 0.32, 1)
INSERT INTO emp VALUES (91, 'iota', 4, 54000, NULL, 1)
INSERT INTO emp VALUES (92, 'gamma', 3, 103000, 2.87, 1)
INSERT INTO emp VALUES (93, 'iota', 5, 43000, 6.31, 0)
INSERT INTO emp VALUES (94, NULL, NULL, NULL, 3.76, 0)
INSERT INTO emp VALUES (95, NULL, 1, 57000, 0.04, 1)
INSERT INTO emp VALUES (96, 'lambda', 6, 116000, 3.25, 0)
INSERT INTO emp VALUES (97, 'theta', 12, 77000, NULL, 1)
INSERT INTO emp VALUES (98, 'gamma', 11, 46000, NULL, 1)
INSERT INTO emp VALUES (99, 'gamma', 10, NULL, 8.07, 0)
INSERT INTO emp VALUES (100, 'alpha', 6, NULL, 4.0, 0)
INSERT INTO emp VALUES (101, 'alpha', 13, 111000, NULL, 1)
INSERT INTO emp VALUES (102, NULL, 9, 114000, NULL, 1)
INSERT INTO emp VALUES (103, 'epsilon', 6, 83000, 8.11, 1)
INSERT INTO emp VALUES (104, NULL, 12, 41000, 6.75, 1)
INSERT INTO emp VALUES (105, 'beta', 6, 77000, NULL, 0)
INSERT INTO emp VALUES (106, 'mu', 3, 83000, 0.32, 1)
INSERT INTO emp VALUES (107, 'iota', 12, 117000, 2.14, 1)
INSERT INTO emp VALUES (108, 'gamma', 14, 57000, 3.12, 0)
INSERT INTO emp VALUES (109, 'delta', 13, 71000, NULL, 1)
INSERT INTO emp VALUES (110, 'beta', 8, NULL, 8.61, 1)
INSERT INTO emp VALUES (111, 'alpha', 1, NULL, NULL, 1)
INSERT INTO emp VALUES (112, 'iota', NULL, 56000, 5.57, 1)
INSERT INTO emp VALUES (113, 'beta', 3, NULL, NULL, 1)
INSERT INTO emp VALUES (114, 'lambda', 4, 47000, 2.91, 1)
INSERT INTO emp VALUES (115, 'lambda', 12, 30000, NULL, 0)
INSERT INTO emp VALUES (116, NULL, 5, 91000, 6.65, 1)
INSERT INTO emp VALUES (117, 'delta', NULL, 47000, NULL, 1)
INSERT INTO emp VALUES (118, 'iota', 7, 97000, NULL, 0)
INSERT INTO emp VALUES (119, 'iota', 2, 81000, NULL, 0)
INSERT INTO emp VALUES (120, 'theta', NULL, 105000, NULL, 1)
INSERT INTO emp VALUES (121, 'theta', 15, NULL, 8.3, 0)
INSERT INTO emp VALUES (122, 'kappa', 12, 79000, NULL, 1)
INSERT INTO emp VALUES (123, 'alpha', 9, 98000, 0.45, 0)
INSERT INTO emp VALUES (124, 'theta', 3, 110000, 3.27, 0)
INSERT INTO emp VALUES (125, 'kappa', NULL, 32000, NULL, 0)
INSERT INTO emp VALUES (126, 'mu', 3, 72000, NULL, 0)
INSERT INTO emp VALUES (127, 'gamma', 15, 93000, 0.11, 0)
INSERT INTO emp VALUES (128, 'gamma', 4, 98000, 3.99, 1)
INSERT INTO emp VALUES (129, 'eta', 9, 45000, NULL, 1)
INSERT INTO emp VALUES (130, 'gamma', 7, 117000, NULL, 1)
INSERT INTO emp VALUES (131, 'delta', 2, 31000, NULL, 1)
INSERT INTO emp VALUES (132, 'kappa', 13, 85000, NULL, 1)
INSERT INTO emp VALUES (133, 'iota', 3, 92000, NULL, 0)
INSERT INTO emp VALUES (134, 'delta', 6, 92000, 1.48, 1)
INSERT INTO emp VALUES (135, 'iota', 11, 49000, NULL, 0)
INSERT INTO emp VALUES (136, 'alpha', 5, 99000, 1.26, 0)
INSERT INTO emp VALUES (137, NULL, 11, 119000, NULL, 1)
INSERT INTO emp VALUES (138, 'gamma', 7, 73000, NULL, 0)
INSERT INTO emp VALUES (139, 'epsilon', 6, 109000, 0.66, 0)
INSERT INTO emp VALUES (140, 'beta', 2, 49000, NULL, 0)
INSERT INTO emp VALUES (141, 'theta', 7, 44000, 6.41, 0)
INSERT INTO emp VALUES (142, 'zeta', 2, NULL, 8.8, 0)
INSERT INTO emp VALUES (143, 'delta', 12, 77000, NULL, 0)
INSERT INTO emp VALUES (144, 'lambda', 2, 95000, 7.61, 1)
INSERT INTO emp VALUES (145, 'eta', 2, NULL, 7.3, 0)
INSERT INTO emp VALUES (146, 'iota', 9, 61000, NULL, 0)
INSERT INTO emp VALUES (147, 'gamma', 3, 66000, NULL, 0)
INSERT INTO emp VALUES (148, 'gamma', 4, 48000, NULL, 0)
INSERT INTO emp VALUES (149, 'zeta', 11, 71000, 2.52, 0)
INSERT INTO emp VALUES (150, 'gamma', 12, 67000, NULL, 0)
INSERT INTO emp VALUES (151, NULL, 13, NULL, NULL, 0)
INSERT INTO emp VALUES (152, 'gamma', 4, 109000, NULL, 0)
INSERT INTO emp VALUES (153, 'iota', 12, 112000, 1.86, 0)
INSERT INTO emp VALUES (154, 'epsilon', 7, NULL, NULL, 0)
INSERT INTO emp VALUES (155, 'alpha', 15, 98000, 8.26, 1)
INSERT INTO emp VALUES (156, 'mu', 10, 83000, NULL, 0)
INSERT INTO emp VALUES (157, 'mu', 5, 111000, 3.56, 0)
INSERT INTO emp VALUES (158, 'alpha', 12, 42000, 8.96, 1)
INSERT INTO emp VALUES (159, 'alpha', 13, 54000, 4.97, 1)
INSERT INTO emp VALUES (160, 'kappa', 12, NULL, NULL, 0)
INSERT INTO emp VALUES (161, 'delta', 8, 40000, 8.02, 1)
INSERT INTO emp VALUES (162, 'gamma', 3, 89000, 0.49, 0)
INSERT INTO emp VALUES (163, 'epsilon', NULL, 119000, 4.01, 0)
INSERT INTO emp VALUES (164, 'beta', 14, 79000, 8.89, 0)
INSERT INTO emp VALUES (165, 'lambda', 11, 70000, NULL, 0)
INSERT INTO emp VALUES (166, 'gamma', 10, 38000, NULL, 1)
INSERT INTO emp VALUES (167, 'mu', 7, 60000, NULL, 1)
INSERT INTO emp VALUES (168, 'epsilon', 12, 95000, 1.62, 1)
INSERT INTO emp VALUES (169, 'gamma', NULL, 45000, 6.34, 0)
INSERT INTO emp VALUES (170, 'delta', 4, 70000, 0.42, 1)
INSERT INTO emp VALUES (171, 'kappa', 6, 81000, 7.86, 0)
INSERT INTO emp VALUES (172, 'lambda', 9, NULL, NULL, 0)
INSERT INTO emp VALUES (173, 'mu', 6, NULL, NULL, 1)
INSERT INTO emp VALUES (174, 'iota', 5, 118000, NULL, 0)
INSERT INTO emp VALUES (175, 'kappa', 3, 51000, NULL, 0)
INSERT INTO emp VALUES (176, 'alpha', 1, NULL, 8.0, 1)
INSERT INTO emp VALUES (177, 'zeta', 3, 66000, 0.37, 0)
INSERT INTO emp VALUES (178, 'alpha', 5, 63000, NULL, 0)
INSERT INTO emp VALUES (179, 'theta', 9, 72000, 4.04, 1)
INSERT INTO emp VALUES (180, 'delta', 11, 82000, NULL, 1)
INSERT INTO emp VALUES (181, 'iota', NULL, 83000, 5.78, 0)
INSERT INTO emp VALUES (182, 'eta', 4, 56000, 8.95, 1)
INSERT INTO emp VALUES (183, 'epsilon', 12, NULL, 3.16, 1)
INSERT INTO emp VALUES (184, 'alpha', 2, 58000, NULL, 1)
INSERT INTO emp VALUES (185, 'alpha', 9, 32000, 8.51, 0)
INSERT INTO emp VALUES (186, 'gamma', 13, 69000, 2.12, 1)
INSERT INTO emp VALUES (187, 'iota', 5, 34000, 4.74, 1)
INSERT INTO emp VALUES (188, 'beta', 13, 34000, 4.94, 0)
INSERT INTO emp VALUES (189, 'alpha', 11, NULL, NULL, 0)
INSERT INTO emp VALUES (190, 'lambda', 13, 46000, 0.58, 0)
INSERT INTO emp VALUES (191, 'kappa', 14, 98000, 4.26, 1)
INSERT INTO emp VALUES (192, 'lambda', 8, 47000, NULL, 1)
INSERT INTO emp VALUES (193, 'delta', 8, 107000, NULL, 1)
INSERT INTO emp VALUES (194, 'theta', 2, 102000, NULL, 0)
INSERT INTO emp VALUES (195, 'delta', 4, NULL, NULL, 0)
INSERT INTO emp VALUES (196, 'mu', NULL, 68000, 6.13, 0)
INSERT INTO emp VALUES (197, 'iota', 1, 108000, NULL, 0)
INSERT INTO emp VALUES (198, 'mu', 15, 61000, NULL, 0)
INSERT INTO emp VALUES (199, 'lambda', 3, 44000, NULL, 1)
INSERT INTO emp VALUES (200, 'epsilon', 2, 91000, NULL, 0)
INSERT INTO proj VALUES (1, 215, 'p28', 30)
INSERT INTO proj VALUES (2, 216, 'p14', 13)
INSERT INTO proj VALUES (3, 164, 'p11', 24)
INSERT INTO proj VALUES (4, 182, 'p23', 35)
INSERT INTO proj VALUES (5, 65, 'p5', 23)
INSERT INTO proj VALUES (6, 162, 'p11', 37)
INSERT INTO proj VALUES (7, 177, 'p6', 25)
INSERT INTO proj VALUES (8, 108, 'p21', 27)
INSERT INTO proj VALUES (9, 179, 'p11', 16)
INSERT INTO proj VALUES (10, 48, 'p2', 40)
INSERT INTO proj VALUES (11, 225, 'p23', 26)
INSERT INTO proj VALUES (12, 96, 'p25', 8)
INSERT INTO proj VALUES (13, 119, 'p28', 37)
INSERT INTO proj VALUES (14, 201, 'p29', 2)
INSERT INTO proj VALUES (15, 67, 'p10', 8)
INSERT INTO proj VALUES (16, 218, 'p4', 23)
INSERT INTO proj VALUES (17, 139, 'p25', 24)
INSERT INTO proj VALUES (18, 73, 'p30', 21)
INSERT INTO proj VALUES (19, 136, 'p19', 26)
INSERT INTO proj VALUES (20, 115, 'p2', 27)
INSERT INTO proj VALUES (21, 195, 'p13', 28)
INSERT INTO proj VALUES (22, 196, 'p19', 9)
INSERT INTO proj VALUES (23, 133, 'p20', 27)
INSERT INTO proj VALUES (24, 19, 'p27', 26)
INSERT INTO proj VALUES (25, 7, 'p26', 3)
INSERT INTO proj VALUES (26, 182, 'p14', 11)
INSERT INTO proj VALUES (27, 66, 'p14', 38)
INSERT INTO proj VALUES (28, 12, 'p17', 7)
INSERT INTO proj VALUES (29, 85, 'p15', 30)
INSERT INTO proj VALUES (30, 116, 'p22', 19)
INSERT INTO proj VALUES (31, 170, 'p1', 37)
INSERT INTO proj VALUES (32, 144, 'p6', 8)
INSERT INTO proj VALUES (33, 163, 'p13', 16)
INSERT INTO proj VALUES (34, 61, 'p3', 16)
INSERT INTO proj VALUES (35, 41, 'p12', 33)
INSERT INTO proj VALUES (36, 88, 'p24', 35)
INSERT INTO proj VALUES (37, 183, 'p25', 28)
INSERT INTO proj VALUES (38, 111, 'p24', 35)
INSERT INTO proj VALUES (39, 214, 'p24', 24)
INSERT INTO proj VALUES (40, 218, 'p8', 23)
INSERT INTO proj VALUES (41, 180, 'p29', 6)
INSERT INTO proj VALUES (42, 92, 'p16', 9)
INSERT INTO proj VALUES (43, 50, 'p17', 7)
INSERT INTO proj VALUES (44, 162, 'p9', 11)
INSERT INTO proj VALUES (45, 171, 'p26', 11)
INSERT INTO proj VALUES (46, 192, 'p17', 14)
INSERT INTO proj VALUES (47, 41, 'p27', 9)
INSERT INTO proj VALUES (48, 132, 'p30', 21)
INSERT INTO proj VALUES (49, 8, 'p2', 18)
INSERT INTO proj VALUES (50, 190, 'p21', 15)
INSERT INTO proj VALUES (51, 136, 'p18', 26)
INSERT INTO proj VALUES (52, 46, 'p11', 35)
INSERT INTO proj VALUES (53, 44, 'p19', 36)
INSERT INTO proj VALUES (54, 227, 'p26', 16)
INSERT INTO proj VALUES (55, 219, 'p13', 17)
INSERT INTO proj VALUES (56, 50, 'p24', 9)
INSERT INTO proj VALUES (57, 198, 'p11', 5)
INSERT INTO proj VALUES (58, 68, 'p26', 9)
INSERT INTO proj VALUES (59, 218, 'p5', 10)
INSERT INTO proj VALUES (60, 209, 'p2', 39)
INSERT INTO proj VALUES (61, 45, 'p1', 11)
INSERT INTO proj VALUES (62, 180, 'p16', 26)
INSERT INTO proj VALUES (63, 69, 'p26', 20)
INSERT INTO proj VALUES (64, 142, 'p14', 10)
INSERT INTO proj VALUES (65, 114, 'p14', 5)
INSERT INTO proj VALUES (66, 214, 'p28', 13)
INSERT INTO proj VALUES (67, 72, 'p27', 40)
INSERT INTO proj VALUES (68, 142, 'p17', 20)
INSERT INTO proj VALUES (69, 80, 'p7', 2)
INSERT INTO proj VALUES (70, 118, 'p2', 20)
INSERT INTO proj VALUES (71, 108, 'p30', 16)
INSERT INTO proj VALUES (72, 181, 'p28', 13)
INSERT INTO proj VALUES (73, 114, 'p26', 25)
INSERT INTO proj VALUES (74, 147, 'p8', 9)
INSERT INTO proj VALUES (75, 129, 'p13', 24)
INSERT INTO proj VALUES (76, 171, 'p5', 10)
INSERT INTO proj VALUES (77, 91, 'p11', 9)
INSERT INTO proj VALUES (78, 223, 'p23', 23)
INSERT INTO proj VALUES (79, 53, 'p14', 3)
INSERT INTO proj VALUES (80, 12, 'p10', 7)
INSERT INTO proj VALUES (81, 22, 'p26', 5)
INSERT INTO proj VALUES (82, 31, 'p24', 21)
INSERT INTO proj VALUES (83, 139, 'p8', 38)
INSERT INTO proj VALUES (84, 126, 'p12', 22)
INSERT INTO proj VALUES (85, 194, 'p10', 36)
INSERT INTO proj VALUES (86, 29, 'p17', 19)
INSERT INTO proj VALUES (87, 177, 'p9', 21)
INSERT INTO proj VALUES (88, 172, 'p27', 13)
INSERT INTO proj VALUES (89, 218, 'p1', 37)
INSERT INTO proj VALUES (90, 133, 'p1', 34)
INSERT INTO proj VALUES (91, 27, 'p16', 8)
INSERT INTO proj VALUES (92, 170, 'p25', 28)
INSERT INTO proj VALUES (93, 201, 'p6', 27)
INSERT INTO proj VALUES (94, 25, 'p3', 21)
INSERT INTO proj VALUES (95, 48, 'p13', 19)
INSERT INTO proj VALUES (96, 104, 'p16', 18)
INSERT INTO proj VALUES (97, 102, 'p3', 29)
INSERT INTO proj VALUES (98, 91, 'p30', 15)
INSERT INTO proj VALUES (99, 33, 'p30', 24)
INSERT INTO proj VALUES (100, NULL, 'p30', 21)
INSERT INTO proj VALUES (101, 201, 'p15', 34)
INSERT INTO proj VALUES (102, 9, 'p27', 20)
INSERT INTO proj VALUES (103, 81, 'p1', 4)
INSERT INTO proj VALUES (104, 175, 'p16', 14)
INSERT INTO proj VALUES (105, 86, 'p7', 24)
INSERT INTO proj VALUES (106, 35, 'p17', 9)
INSERT INTO proj VALUES (107, 171, 'p6', 28)
INSERT INTO proj VALUES (108, 227, 'p21', 37)
INSERT INTO proj VALUES (109, 141, 'p1', 30)
INSERT INTO proj VALUES (110, 33, 'p22', 4)
INSERT INTO proj VALUES (111, 84, 'p29', 12)
INSERT INTO proj VALUES (112, 77, 'p15', 36)
INSERT INTO proj VALUES (113, 106, 'p19', 31)
INSERT INTO proj VALUES (114, 119, 'p1', 10)
INSERT INTO proj VALUES (115, 124, 'p4', 4)
INSERT INTO proj VALUES (116, 85, 'p20', 5)
INSERT INTO proj VALUES (117, 214, 'p1', 21)
INSERT INTO proj VALUES (118, 42, 'p14', 6)
INSERT INTO proj VALUES (119, 215, 'p19', 25)
INSERT INTO proj VALUES (120, 50, 'p6', 29)
INSERT INTO proj VALUES (121, 217, 'p7', 31)
INSERT INTO proj VALUES (122, 44, 'p11', 25)
INSERT INTO proj VALUES (123, 27, 'p27', 25)
INSERT INTO proj VALUES (124, 154, 'p2', 16)
INSERT INTO proj VALUES (125, 86, 'p3', 30)
INSERT INTO proj VALUES (126, 180, 'p8', 30)
INSERT INTO proj VALUES (127, 189, 'p7', 24)
INSERT INTO proj VALUES (128, 188, 'p22', 37)
INSERT INTO proj VALUES (129, 11, 'p14', 39)
INSERT INTO proj VALUES (130, 74, 'p5', 11)
INSERT INTO proj VALUES (131, 222, 'p16', 7)
INSERT INTO proj VALUES (132, 221, 'p12', 36)
INSERT INTO proj VALUES (133, 193, 'p16', 9)
INSERT INTO proj VALUES (134, 98, 'p10', 1)
INSERT INTO proj VALUES (135, 103, 'p20', 27)
INSERT INTO proj VALUES (136, 5, 'p12', 39)
INSERT INTO proj VALUES (137, 113, 'p13', 35)
INSERT INTO proj VALUES (138, 103, 'p7', 19)
INSERT INTO proj VALUES (139, 137, 'p18', 33)
INSERT INTO proj VALUES (140, 73, 'p21', 3)
INSERT INTO proj VALUES (141, 96, 'p26', 13)
INSERT INTO proj VALUES (142, 95, 'p18', 39)
INSERT INTO proj VALUES (143, 217, 'p8', 14)
INSERT INTO proj VALUES (144, 47, 'p27', 25)
INSERT INTO proj VALUES (145, 49, 'p6', 23)
INSERT INTO proj VALUES (146, 164, 'p22', 8)
INSERT INTO proj VALUES (147, 126, 'p14', 3)
INSERT INTO proj VALUES (148, 171, 'p15', 37)
INSERT INTO proj VALUES (149, 181, 'p26', 37)
INSERT INTO proj VALUES (150, 143, 'p11', 32)
INSERT INTO proj VALUES (151, 220, 'p24', 9)
INSERT INTO proj VALUES (152, 178, 'p18', 16)
INSERT INTO proj VALUES (153, 106, 'p22', 30)
INSERT INTO proj VALUES (154, 50, 'p4', 11)
INSERT INTO proj VALUES (155, 53, 'p7', 8)
INSERT INTO proj VALUES (156, 83, 'p16', 29)
INSERT INTO proj VALUES (157, 228, 'p6', 20)
INSERT INTO proj VALUES (158, 27, 'p16', 9)
INSERT INTO proj VALUES (159, 50, 'p29', 18)
INSERT INTO proj VALUES (160, 220, 'p1', 33)
INSERT INTO proj VALUES (161, 61, 'p16', 38)
INSERT INTO proj VALUES (162, 161, 'p12', 35)
INSERT INTO proj VALUES (163, 105, 'p30', 36)
INSERT INTO proj VALUES (164, 217, 'p14', 31)
INSERT INTO proj VALUES (165, 5, 'p11', 9)
INSERT INTO proj VALUES (166, 111, 'p23', 5)
INSERT INTO proj VALUES (167, 214, 'p16', 36)
INSERT INTO proj VALUES (168, 134, 'p27', 13)
INSERT INTO proj VALUES (169, 162, 'p23', 28)
INSERT INTO proj VALUES (170, 20, 'p15', 10)
INSERT INTO proj VALUES (171, 104, 'p6', 15)
INSERT INTO proj VALUES (172, 84, 'p2', 15)
INSERT INTO proj VALUES (173, 215, 'p11', 24)
INSERT INTO proj VALUES (174, 75, 'p25', 35)
INSERT INTO proj VALUES (175, 110, 'p10', 28)
INSERT INTO proj VALUES (176, 91, 'p26', 8)
INSERT INTO proj VALUES (177, 90, 'p7', 30)
INSERT INTO proj VALUES (178, 5, 'p8', 39)
INSERT INTO proj VALUES (179, 121, 'p20', 30)
INSERT INTO proj VALUES (180, 205, 'p6', 22)
INSERT INTO proj VALUES (181, 25, 'p30', 5)
INSERT INTO proj VALUES (182, 120, 'p15', 38)
INSERT INTO proj VALUES (183, 225, 'p9', 38)
INSERT INTO proj VALUES (184, 170, 'p12', 23)
INSERT INTO proj VALUES (185, 102, 'p18', 19)
INSERT INTO proj VALUES (186, 92, 'p25', 7)
INSERT INTO proj VALUES (187, 120, 'p20', 10)
INSERT INTO proj VALUES (188, 217, 'p4', 34)
INSERT INTO proj VALUES (189, 191, 'p7', 3)
INSERT INTO proj VALUES (190, 19, 'p24', 2)
INSERT INTO proj VALUES (191, 33, 'p22', 10)
INSERT INTO proj VALUES (192, 176, 'p5', 21)
INSERT INTO proj VALUES (193, 171, 'p22', 4)
INSERT INTO proj VALUES (194, 171, 'p1', 2)
INSERT INTO proj VALUES (195, 80, 'p9', 39)
INSERT INTO proj VALUES (196, 219, 'p7', 32)
INSERT INTO proj VALUES (197, 178, 'p30', 9)
INSERT INTO proj VALUES (198, 83, 'p20', 28)
INSERT INTO proj VALUES (199, 24, 'p28', 38)
INSERT INTO proj VALUES (200, 189, 'p4', 27)
INSERT INTO proj VALUES (201, 223, 'p20', 19)
INSERT INTO proj VALUES (202, 121, 'p21', 2)
INSERT INTO proj VALUES (203, 181, 'p10', 25)
INSERT INTO proj VALUES (204, 115, 'p7', 38)
INSERT INTO proj VALUES (205, 225, 'p21', 27)
INSERT INTO proj VALUES (206, 143, 'p21', 6)
INSERT INTO proj VALUES (207, 9, 'p23', 5)
INSERT INTO proj VALUES (208, 40, 'p11', 22)
INSERT INTO proj VALUES (209, 78, 'p1', 8)
INSERT INTO proj VALUES (210, 106, 'p4', 20)
INSERT INTO proj VALUES (211, 196, 'p4', 34)
INSERT INTO proj VALUES (212, 41, 'p24', 21)
INSERT INTO proj VALUES (213, 119, 'p2', 22)
INSERT INTO proj VALUES (214, 90, 'p25', 20)
INSERT INTO proj VALUES (215, 170, 'p20', 2)
INSERT INTO proj VALUES (216, 128, 'p5', 8)
INSERT INTO proj VALUES (217, 75, 'p4', 16)
INSERT INTO proj VALUES (218, 66, 'p9', 37)
INSERT INTO proj VALUES (219, 53, 'p18', 34)
INSERT INTO proj VALUES (220, 98, 'p26', 21)
INSERT INTO proj VALUES (221, 170, 'p23', 20)
INSERT INTO proj VALUES (222, 34, 'p21', 15)
INSERT INTO proj VALUES (223, 219, 'p24', 37)
INSERT INTO proj VALUES (224, 188, 'p4', 29)
INSERT INTO proj VALUES (225, 190, 'p29', 9)
INSERT INTO proj VALUES (226, 72, 'p3', 34)
INSERT INTO proj VALUES (227, 122, 'p4', 6)
INSERT INTO proj VALUES (228, 193, 'p6', 33)
INSERT INTO proj VALUES (229, 72, 'p19', 13)
INSERT INTO proj VALUES (230, 163, 'p25', 10)
INSERT INTO proj VALUES (231, 174, 'p28', 34)
INSERT INTO proj VALUES (232, 196, 'p30', 2)
INSERT INTO proj VALUES (233, 71, 'p7', 21)
INSERT INTO proj VALUES (234, 39, 'p15', 7)
INSERT INTO proj VALUES (235, 87, 'p10', 24)
INSERT INTO proj VALUES (236, 171, 'p7', 31)
INSERT INTO proj VALUES (237, 23, 'p23', 28)
INSERT INTO proj VALUES (238, 163, 'p10', 5)
INSERT INTO proj VALUES (239, 174, 'p11', 11)
INSERT INTO proj VALUES (240, 68, 'p13', 20)
INSERT INTO proj VALUES (241, 7, 'p26', 36)
INSERT INTO proj VALUES (242, 128, 'p28', 37)
INSERT INTO proj VALUES (243, 85, 'p12', 2)
INSERT INTO proj VALUES (244, 10, 'p12', 7)
INSERT INTO proj VALUES (245, 133, 'p16', 39)
INSERT INTO proj VALUES (246, 28, 'p26', 30)
INSERT INTO proj VALUES (247, 197, 'p6', 17)
INSERT INTO proj VALUES (248, 189, 'p23', 24)
INSERT INTO proj VALUES (249, 193, 'p16', 33)
INSERT INTO proj VALUES (250, 25, 'p1', 39)
INSERT INTO proj VALUES (251, 21, 'p8', 26)
INSERT INTO proj VALUES (252, 38, 'p9', 39)
INSERT INTO proj VALUES (253, 123, 'p22', 36)
INSERT INTO proj VALUES (254, 97, 'p29', 13)
INSERT INTO proj VALUES (255, 145, 'p17', 20)
INSERT INTO proj VALUES (256, 55, 'p3', 39)
INSERT INTO proj VALUES (257, 139, 'p26', 15)
INSERT INTO proj VALUES (258, 65, 'p10', 34)
INSERT INTO proj VALUES (259, 205, 'p8', 11)
INSERT INTO proj VALUES (260, 163, 'p6', 29)
INSERT INTO proj VALUES (261, 55, 'p11', 32)
INSERT INTO proj VALUES (262, 144, 'p25', 13)
INSERT INTO proj VALUES (263, 196, 'p2', 20)
INSERT INTO proj VALUES (264, 220, 'p28', 31)
INSERT INTO proj VALUES (265, 13, 'p22', 11)
INSERT INTO proj VALUES (266, 186, 'p3', 40)
INSERT INTO proj VALUES (267, 23, 'p10', 22)
INSERT INTO proj VALUES (268, 223, 'p25', 40)
INSERT INTO proj VALUES (269, 130, 'p14', 8)
INSERT INTO proj VALUES (270, 111, 'p24', 26)
INSERT INTO proj VALUES (271, 80, 'p8', 39)
INSERT INTO proj VALUES (272, 24, 'p1', 30)
INSERT INTO proj VALUES (273, 220, 'p27', 11)
INSERT INTO proj VALUES (274, 76, 'p12', 24)
INSERT INTO proj VALUES (275, 67, 'p10', 8)
INSERT INTO proj VALUES (276, 185, 'p15', 36)
INSERT INTO proj VALUES (277, 137, 'p16', 25)
INSERT INTO proj VALUES (278, 215, 'p3', 4)
INSERT INTO proj VALUES (279, 55, 'p9', 13)
INSERT INTO proj VALUES (280, 135, 'p23', 7)
INSERT INTO proj VALUES (281, 227, 'p30', 14)
INSERT INTO proj VALUES (282, NULL, 'p7', 22)
INSERT INTO proj VALUES (283, 4, 'p29', 36)
INSERT INTO proj VALUES (284, 188, 'p3', 39)
INSERT INTO proj VALUES (285, 6, 'p5', 39)
INSERT INTO proj VALUES (286, 114, 'p5', 5)
INSERT INTO proj VALUES (287, 114, 'p13', 23)
INSERT INTO proj VALUES (288, 122, 'p11', 6)
INSERT INTO proj VALUES (289, 25, 'p22', 16)
INSERT INTO proj VALUES (290, 169, 'p11', 39)
INSERT INTO proj VALUES (291, 222, 'p27', 1)
INSERT INTO proj VALUES (292, 220, 'p22', 39)
INSERT INTO proj VALUES (293, 144, 'p2', 16)
INSERT INTO proj VALUES (294, 20, 'p16', 22)
INSERT INTO proj VALUES (295, 133, 'p20', 2)
INSERT INTO proj VALUES (296, 211, 'p20', 31)
INSERT INTO proj VALUES (297, 60, 'p30', 37)
INSERT INTO proj VALUES (298, 216, 'p14', 24)
INSERT INTO proj VALUES (299, 133, 'p28', 37)
INSERT INTO proj VALUES (300, 188, 'p17', 13)
SELECT e.id, e.name, d.name FROM emp e JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id ORDER BY d.id, e.id
SELECT e.id, p.id FROM emp e INNER JOIN proj p ON p.emp_id = e.id WHERE p.hours > 30 ORDER BY e.id, p.id
SELECT e.id, d.region FROM emp e JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.region FROM emp e LEFT JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.name, p.title FROM emp e JOIN dept d ON e.dept_id = d.id JOIN proj p ON p.emp_id = e.id ORDER BY e.id, p.id
SELECT e.id, d.name, p.title FROM emp e LEFT JOIN dept d ON e.dept_id = d.id LEFT JOIN proj p ON p.emp_id = e.id WHERE e.id < 40 ORDER BY e.id, p.id
SELECT a.id, b.id FROM dept a JOIN dept b ON a.region = b.region AND a.id < b.id ORDER BY a.id, b.id
SELECT e.id, d.id FROM emp e, dept d WHERE e.dept_id = d.id AND e.salary > 90000 ORDER BY e.id
SELECT COUNT(*) FROM dept d CROSS JOIN dept e
SELECT COUNT(*), COUNT(dept_id), COUNT(salary), SUM(salary), AVG(salary), MIN(salary), MAX(salary) FROM emp
SELECT SUM(bonus), AVG(bonus), MIN(bonus), MAX(bonus), SUM(active), COUNT(DISTINCT dept_id), COUNT(DISTINCT salary) FROM emp
SELECT dept_id, COUNT(*), SUM(salary), AVG(salary), MIN(id), MAX(id) FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT dept_id, COUNT(*) AS n FROM emp GROUP BY dept_id HAVING COUNT(*) > 10 ORDER BY n DESC, dept_id
SELECT dept_id, active, COUNT(*), AVG(bonus) FROM emp GROUP BY dept_id, active ORDER BY dept_id, active
SELECT name, COUNT(*) FROM emp GROUP BY name ORDER BY name
SELECT dept_id, SUM(salary) / COUNT(*), MAX(salary) - MIN(salary) FROM emp WHERE salary IS NOT NULL GROUP BY dept_id ORDER BY dept_id
SELECT d.name, COUNT(e.id), SUM(e.salary) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.name ORDER BY d.name
SELECT d.region, COUNT(*), AVG(e.salary) FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.region ORDER BY d.region
SELECT e.id, SUM(p.hours) FROM emp e JOIN proj p ON p.emp_id = e.id GROUP BY e.id HAVING SUM(p.hours) > 60 ORDER BY e.id
SELECT COUNT(*) FROM emp WHERE 1 = 0
SELECT SUM(salary), AVG(salary), MIN(salary), COUNT(*) FROM emp WHERE id < 0
SELECT dept_id FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT DISTINCT dept_id FROM emp ORDER BY dept_id
SELECT active, COUNT(*) FROM emp GROUP BY active ORDER BY COUNT(*) DESC, active
SELECT MAX(salary), MIN(salary) FROM emp WHERE dept_id = 3
SELECT dept_id, COUNT(*) FROM emp WHERE salary > 50000 GROUP BY dept_id HAVING MAX(salary) > 100000 ORDER BY dept_id
SELECT emp_id, COUNT(*), SUM(hours) FROM proj GROUP BY emp_id ORDER BY emp_id LIMIT 10
SELECT title, MIN(hours), MAX(hours), AVG(hours) FROM proj GROUP BY title ORDER BY title
SELECT id FROM emp WHERE dept_id = 5 ORDER BY id
SELECT id FROM emp WHERE dept_id >= 5 AND dept_id <= 7 ORDER BY id
SELECT id FROM emp WHERE dept_id = 5 AND salary > 60000 ORDER BY id
SELECT id FROM emp WHERE salary = 70000 ORDER BY id
SELECT id FROM emp WHERE salary > 100000 ORDER BY salary, id
SELECT id, name FROM emp WHERE name = 'alpha' ORDER BY id
SELECT id FROM proj WHERE emp_id = 17 ORDER BY id
SELECT id FROM proj WHERE emp_id IS NULL ORDER BY id
SELECT id FROM proj WHERE title = 'p3' AND hours > 10 ORDER BY id
CREATE INDEX emp_dept ON emp (dept_id)
CREATE INDEX emp_salary ON emp (salary)
CREATE INDEX emp_name_dept ON emp (name, dept_id)
CREATE INDEX proj_emp ON proj (emp_id)
CREATE INDEX proj_title_hours ON proj (title, hours)
CREATE UNIQUE INDEX dept_name ON dept (name)
SELECT e.id, e.name, d.name FROM emp e JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id ORDER BY d.id, e.id
SELECT e.id, p.id FROM emp e INNER JOIN proj p ON p.emp_id = e.id WHERE p.hours > 30 ORDER BY e.id, p.id
SELECT e.id, d.region FROM emp e JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.region FROM emp e LEFT JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.name, p.title FROM emp e JOIN dept d ON e.dept_id = d.id JOIN proj p ON p.emp_id = e.id ORDER BY e.id, p.id
SELECT e.id, d.name, p.title FROM emp e LEFT JOIN dept d ON e.dept_id = d.id LEFT JOIN proj p ON p.emp_id = e.id WHERE e.id < 40 ORDER BY e.id, p.id
SELECT a.id, b.id FROM dept a JOIN dept b ON a.region = b.region AND a.id < b.id ORDER BY a.id, b.id
SELECT e.id, d.id FROM emp e, dept d WHERE e.dept_id = d.id AND e.salary > 90000 ORDER BY e.id
SELECT COUNT(*) FROM dept d CROSS JOIN dept e
SELECT COUNT(*), COUNT(dept_id), COUNT(salary), SUM(salary), AVG(salary), MIN(salary), MAX(salary) FROM emp
SELECT SUM(bonus), AVG(bonus), MIN(bonus), MAX(bonus), SUM(active), COUNT(DISTINCT dept_id), COUNT(DISTINCT salary) FROM emp
SELECT dept_id, COUNT(*), SUM(salary), AVG(salary), MIN(id), MAX(id) FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT dept_id, COUNT(*) AS n FROM emp GROUP BY dept_id HAVING COUNT(*) > 10 ORDER BY n DESC, dept_id
SELECT dept_id, active, COUNT(*), AVG(bonus) FROM emp GROUP BY dept_id, active ORDER BY dept_id, active
SELECT name, COUNT(*) FROM emp GROUP BY name ORDER BY name
SELECT dept_id, SUM(salary) / COUNT(*), MAX(salary) - MIN(salary) FROM emp WHERE salary IS NOT NULL GROUP BY dept_id ORDER BY dept_id
SELECT d.name, COUNT(e.id), SUM(e.salary) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.name ORDER BY d.name
SELECT d.region, COUNT(*), AVG(e.salary) FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.region ORDER BY d.region
SELECT e.id, SUM(p.hours) FROM emp e JOIN proj p ON p.emp_id = e.id GROUP BY e.id HAVING SUM(p.hours) > 60 ORDER BY e.id
SELECT COUNT(*) FROM emp WHERE 1 = 0
SELECT SUM(salary), AVG(salary), MIN(salary), COUNT(*) FROM emp WHERE id < 0
SELECT dept_id FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT DISTINCT dept_id FROM emp ORDER BY dept_id
SELECT active, COUNT(*) FROM emp GROUP BY active ORDER BY COUNT(*) DESC, active
SELECT MAX(salary), MIN(salary) FROM emp WHERE dept_id = 3
SELECT dept_id, COUNT(*) FROM emp WHERE salary > 50000 GROUP BY dept_id HAVING MAX(salary) > 100000 ORDER BY dept_id
SELECT emp_id, COUNT(*), SUM(hours) FROM proj GROUP BY emp_id ORDER BY emp_id LIMIT 10
SELECT title, MIN(hours), MAX(hours), AVG(hours) FROM proj GROUP BY title ORDER BY title
SELECT id FROM emp WHERE dept_id = 5 ORDER BY id
SELECT id FROM emp WHERE dept_id >= 5 AND dept_id <= 7 ORDER BY id
SELECT id FROM emp WHERE dept_id = 5 AND salary > 60000 ORDER BY id
SELECT id FROM emp WHERE salary = 70000 ORDER BY id
SELECT id FROM emp WHERE salary > 100000 ORDER BY salary, id
SELECT id, name FROM emp WHERE name = 'alpha' ORDER BY id
SELECT id FROM proj WHERE emp_id = 17 ORDER BY id
SELECT id FROM proj WHERE emp_id IS NULL ORDER BY id
SELECT id FROM proj WHERE title = 'p3' AND hours > 10 ORDER BY id
ANALYZE
SELECT e.id, e.name, d.name FROM emp e JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id ORDER BY d.id, e.id
SELECT e.id, p.id FROM emp e INNER JOIN proj p ON p.emp_id = e.id WHERE p.hours > 30 ORDER BY e.id, p.id
SELECT e.id, d.region FROM emp e JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.region FROM emp e LEFT JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.name, p.title FROM emp e JOIN dept d ON e.dept_id = d.id JOIN proj p ON p.emp_id = e.id ORDER BY e.id, p.id
SELECT e.id, d.name, p.title FROM emp e LEFT JOIN dept d ON e.dept_id = d.id LEFT JOIN proj p ON p.emp_id = e.id WHERE e.id < 40 ORDER BY e.id, p.id
SELECT a.id, b.id FROM dept a JOIN dept b ON a.region = b.region AND a.id < b.id ORDER BY a.id, b.id
SELECT e.id, d.id FROM emp e, dept d WHERE e.dept_id = d.id AND e.salary > 90000 ORDER BY e.id
SELECT COUNT(*) FROM dept d CROSS JOIN dept e
SELECT COUNT(*), COUNT(dept_id), COUNT(salary), SUM(salary), AVG(salary), MIN(salary), MAX(salary) FROM emp
SELECT SUM(bonus), AVG(bonus), MIN(bonus), MAX(bonus), SUM(active), COUNT(DISTINCT dept_id), COUNT(DISTINCT salary) FROM emp
SELECT dept_id, COUNT(*), SUM(salary), AVG(salary), MIN(id), MAX(id) FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT dept_id, COUNT(*) AS n FROM emp GROUP BY dept_id HAVING COUNT(*) > 10 ORDER BY n DESC, dept_id
SELECT dept_id, active, COUNT(*), AVG(bonus) FROM emp GROUP BY dept_id, active ORDER BY dept_id, active
SELECT name, COUNT(*) FROM emp GROUP BY name ORDER BY name
SELECT dept_id, SUM(salary) / COUNT(*), MAX(salary) - MIN(salary) FROM emp WHERE salary IS NOT NULL GROUP BY dept_id ORDER BY dept_id
SELECT d.name, COUNT(e.id), SUM(e.salary) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.name ORDER BY d.name
SELECT d.region, COUNT(*), AVG(e.salary) FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.region ORDER BY d.region
SELECT e.id, SUM(p.hours) FROM emp e JOIN proj p ON p.emp_id = e.id GROUP BY e.id HAVING SUM(p.hours) > 60 ORDER BY e.id
SELECT COUNT(*) FROM emp WHERE 1 = 0
SELECT SUM(salary), AVG(salary), MIN(salary), COUNT(*) FROM emp WHERE id < 0
SELECT dept_id FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT DISTINCT dept_id FROM emp ORDER BY dept_id
SELECT active, COUNT(*) FROM emp GROUP BY active ORDER BY COUNT(*) DESC, active
SELECT MAX(salary), MIN(salary) FROM emp WHERE dept_id = 3
SELECT dept_id, COUNT(*) FROM emp WHERE salary > 50000 GROUP BY dept_id HAVING MAX(salary) > 100000 ORDER BY dept_id
SELECT emp_id, COUNT(*), SUM(hours) FROM proj GROUP BY emp_id ORDER BY emp_id LIMIT 10
SELECT title, MIN(hours), MAX(hours), AVG(hours) FROM proj GROUP BY title ORDER BY title
SELECT id FROM emp WHERE dept_id = 5 ORDER BY id
SELECT id FROM emp WHERE dept_id >= 5 AND dept_id <= 7 ORDER BY id
SELECT id FROM emp WHERE dept_id = 5 AND salary > 60000 ORDER BY id
SELECT id FROM emp WHERE salary = 70000 ORDER BY id
SELECT id FROM emp WHERE salary > 100000 ORDER BY salary, id
SELECT id, name FROM emp WHERE name = 'alpha' ORDER BY id
SELECT id FROM proj WHERE emp_id = 17 ORDER BY id
SELECT id FROM proj WHERE emp_id IS NULL ORDER BY id
SELECT id FROM proj WHERE title = 'p3' AND hours > 10 ORDER BY id
INSERT INTO dept VALUES (50, 'dept1', 'x')
CREATE UNIQUE INDEX emp_bad ON emp (dept_id)
UPDATE emp SET dept_id = 3 WHERE id <= 30
UPDATE emp SET salary = salary + 1 WHERE dept_id = 3
DELETE FROM emp WHERE dept_id = 4
DELETE FROM proj WHERE emp_id IN (1, 2, 3, 4, 5)
SELECT e.id, e.name, d.name FROM emp e JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT e.id, d.name FROM emp e LEFT JOIN dept d ON e.dept_id = d.id ORDER BY e.id
SELECT d.id, e.id FROM dept d LEFT JOIN emp e ON e.dept_id = d.id ORDER BY d.id, e.id
SELECT e.id, p.id FROM emp e INNER JOIN proj p ON p.emp_id = e.id WHERE p.hours > 30 ORDER BY e.id, p.id
SELECT e.id, d.region FROM emp e JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.region FROM emp e LEFT JOIN dept d ON e.dept_id = d.id AND d.region = 'north' ORDER BY e.id
SELECT e.id, d.name, p.title FROM emp e JOIN dept d ON e.dept_id = d.id JOIN proj p ON p.emp_id = e.id ORDER BY e.id, p.id
SELECT e.id, d.name, p.title FROM emp e LEFT JOIN dept d ON e.dept_id = d.id LEFT JOIN proj p ON p.emp_id = e.id WHERE e.id < 40 ORDER BY e.id, p.id
SELECT a.id, b.id FROM dept a JOIN dept b ON a.region = b.region AND a.id < b.id ORDER BY a.id, b.id
SELECT e.id, d.id FROM emp e, dept d WHERE e.dept_id = d.id AND e.salary > 90000 ORDER BY e.id
SELECT COUNT(*) FROM dept d CROSS JOIN dept e
SELECT COUNT(*), COUNT(dept_id), COUNT(salary), SUM(salary), AVG(salary), MIN(salary), MAX(salary) FROM emp
SELECT SUM(bonus), AVG(bonus), MIN(bonus), MAX(bonus), SUM(active), COUNT(DISTINCT dept_id), COUNT(DISTINCT salary) FROM emp
SELECT dept_id, COUNT(*), SUM(salary), AVG(salary), MIN(id), MAX(id) FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT dept_id, COUNT(*) AS n FROM emp GROUP BY dept_id HAVING COUNT(*) > 10 ORDER BY n DESC, dept_id
SELECT dept_id, active, COUNT(*), AVG(bonus) FROM emp GROUP BY dept_id, active ORDER BY dept_id, active
SELECT name, COUNT(*) FROM emp GROUP BY name ORDER BY name
SELECT dept_id, SUM(salary) / COUNT(*), MAX(salary) - MIN(salary) FROM emp WHERE salary IS NOT NULL GROUP BY dept_id ORDER BY dept_id
SELECT d.name, COUNT(e.id), SUM(e.salary) FROM dept d LEFT JOIN emp e ON e.dept_id = d.id GROUP BY d.name ORDER BY d.name
SELECT d.region, COUNT(*), AVG(e.salary) FROM emp e JOIN dept d ON e.dept_id = d.id GROUP BY d.region ORDER BY d.region
SELECT e.id, SUM(p.hours) FROM emp e JOIN proj p ON p.emp_id = e.id GROUP BY e.id HAVING SUM(p.hours) > 60 ORDER BY e.id
SELECT COUNT(*) FROM emp WHERE 1 = 0
SELECT SUM(salary), AVG(salary), MIN(salary), COUNT(*) FROM emp WHERE id < 0
SELECT dept_id FROM emp GROUP BY dept_id ORDER BY dept_id
SELECT DISTINCT dept_id FROM emp ORDER BY dept_id
SELECT active, COUNT(*) FROM emp GROUP BY active ORDER BY COUNT(*) DESC, active
SELECT MAX(salary), MIN(salary) FROM emp WHERE dept_id = 3
SELECT dept_id, COUNT(*) FROM emp WHERE salary > 50000 GROUP BY dept_id HAVING MAX(salary) > 100000 ORDER BY dept_id
SELECT emp_id, COUNT(*), SUM(hours) FROM proj GROUP BY emp_id ORDER BY emp_id LIMIT 10
SELECT title, MIN(hours), MAX(hours), AVG(hours) FROM proj GROUP BY title ORDER BY title
SELECT id FROM emp WHERE dept_id = 5 ORDER BY id
SELECT id FROM emp WHERE dept_id >= 5 AND dept_id <= 7 ORDER BY id
SELECT id FROM emp WHERE dept_id = 5 AND salary > 60000 ORDER BY id
SELECT id FROM emp WHERE salary = 70000 ORDER BY id
SELECT id FROM emp WHERE salary > 100000 ORDER BY salary, id
SELECT id, name FROM emp WHERE name = 'alpha' ORDER BY id
SELECT id FROM proj WHERE emp_id = 17 ORDER BY id
SELECT id FROM proj WHERE emp_id IS NULL ORDER BY id
SELECT id FROM proj WHERE title = 'p3' AND hours > 10 ORDER BY id
INSERT INTO emp VALUES (1000, 'new', 3, 5000, 1.5, 1)
INSERT INTO emp VALUES (1001, 'new', NULL, NULL, NULL, 0)
SELECT id FROM emp WHERE dept_id = 3 AND id > 900 ORDER BY id
SELECT id FROM emp WHERE dept_id IS NULL AND id > 900 ORDER BY id
ANALYZE emp
SELECT id FROM emp WHERE dept_id = 3 AND id > 900 ORDER BY id
DROP INDEX emp_dept
SELECT dept_id, COUNT(*) FROM emp GROUP BY dept_id ORDER BY dept_id
VACUUM
SELECT dept_id, COUNT(*) FROM emp GROUP BY dept_id ORDER BY dept_id
