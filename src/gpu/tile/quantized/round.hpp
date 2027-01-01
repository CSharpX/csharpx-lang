float scaled = value / step;
            // Clamp before converting. A NaN weight maps to zero. Infinite
            // weights saturate and do not affect the finite channel scale.
            float mag = scaled < 0.0f ? -scaled : scaled;
            mag = mag != mag ? 0.0f : (mag > 127.0f ? 127.0f : mag);
            int base = int(mag);
            float part = mag - float(base);
            if (part > 0.5f || (part == 0.5f && (base & 1))) ++base;
            int8_t code = int8_t(scaled < 0.0f ? -base : base);
