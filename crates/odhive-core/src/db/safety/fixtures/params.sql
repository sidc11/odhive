-- A production database's settings (both versions).
INSERT INTO ir_config_parameter (key, value) VALUES
    ('database.uuid', '8a6e1e3c-5d1f-4a43-9e38-2b2f4c1d7a11'),
    ('database.create_date', '2024-03-01 09:00:00'),
    ('database.enterprise_code', 'M240301123456'),
    ('database.expiration_date', '2027-03-01 00:00:00'),
    ('web.base.url', 'https://erp.client.example'),
    ('web.base.url.freeze', 'True'),
    ('auth_totp.policy', 'employee_required'),
    ('mail.catchall.domain', 'client.example'),
    ('mail.web_push_vapid_private_key', 'private'),
    ('mail.web_push_vapid_public_key', 'public');
