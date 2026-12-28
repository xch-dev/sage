import { useErrors } from '@/hooks/useErrors';
import { toCustomError } from '@/lib/errors';
import { logoutAndUpdateState } from '@/state';
import { useNavigate } from 'react-router-dom';

export function useLogout() {
  const { addError } = useErrors();
  const navigate = useNavigate();

  return () =>
    logoutAndUpdateState()
      .then(() => navigate('/'))
      .catch((error) => addError(toCustomError(error)));
}
