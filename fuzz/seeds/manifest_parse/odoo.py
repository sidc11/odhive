# -*- coding: utf-8 -*-
{
    'name': "Shop extras",
    'version': '19.0.1.0.0',
    'depends': ['sale', 'stock'],
    'external_dependencies': {'python': ['requests>=2', "phonenumbers"], 'bin': []},
    'data': [
        'security/ir.model.access.csv',
        'views/views.xml',
    ],
    'installable': True,
    'auto_install': False,
    'license': 'LGPL-3',
    'sequence': -1, 'price': 1.5e2, 'flags': (1, 0x1F, 0o7, 0b1, 1_000),
    'raw': r'\d+' b'' u'x' """long
text""",
    'set': {1, 2}, 'none': None,
}
